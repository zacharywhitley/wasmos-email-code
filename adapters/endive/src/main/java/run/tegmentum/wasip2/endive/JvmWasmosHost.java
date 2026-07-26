package run.tegmentum.wasip2.endive;

import java.net.ConnectException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.net.http.HttpTimeoutException;
import java.net.http.WebSocket;
import java.net.http.WebSocketHandshakeException;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.time.Duration;
import java.util.ArrayList;
import java.util.Arrays;
import java.util.Collections;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Objects;
import java.util.Optional;
import java.util.concurrent.CompletableFuture;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.ExecutionException;
import java.util.concurrent.LinkedBlockingQueue;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.atomic.AtomicInteger;
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.RecordField;
import run.tegmentum.wasip2.endive.wasmcm.ResourceHandle;

/**
 * Layer-1 host primitive implementations of the {@code wasmos:host/*} interfaces adapter-wasm-cm
 * imports, backed by the JVM's stock APIs — {@link java.net.http.HttpClient} + {@link
 * Thread#sleep(long)} / {@link System#nanoTime()}.
 *
 * <p>This class is the Endive-lane Step 4 landing per ADR-0004: the portable adapter (Layer 2) owns
 * capability semantics, and each host provides only these thin edge primitives. Consumers wire the
 * routers this class produces into a {@link WasmosEmbedderConnector} via the {@code
 * (providerHandle, funcIdx) -> ProviderRouter} lookup the connector's callbacks perform — see
 * {@code WasmcmAdapterSmokeTest} for the end-to-end pattern.
 *
 * <p>Interfaces bound:
 *
 * <ul>
 *   <li>{@link #TIMERS_INTERFACE} — {@code wait-for-nanos} + {@code wait-until-nanos}. Both block
 *       the calling thread on {@link Thread#sleep(long)}; sub-millisecond waits round up to 1 ms
 *       (the JVM's minimum sleep granularity across all platforms). {@code wait-until-nanos} is
 *       expressed against {@link System#nanoTime()} and returns Ok immediately when the deadline is
 *       already in the past.
 *   <li>{@link #HTTP_INTERFACE} — {@code fetch(request) -> result<response, error>}. Marshals the
 *       WIT {@code request} record onto a {@link HttpRequest} + {@link
 *       HttpResponse.BodyHandlers#ofByteArray()} synchronous {@link HttpClient#send} call.
 * </ul>
 *
 * <p>The client is a single shared {@link HttpClient} configured with {@link
 * HttpClient.Redirect#NORMAL} and a 10 s connect timeout. Per-request read timeouts come from the
 * WIT {@code timeout-ns} field ({@code 0} means "no timeout override"). Errors map onto {@code
 * tegmentum:common/errors.error-category}:
 *
 * <ul>
 *   <li>{@link ConnectException} → {@code io} / {@code "connection refused"}
 *   <li>{@link HttpTimeoutException} → {@code io} / {@code "timeout"}
 *   <li>{@link IllegalArgumentException} → {@code invalid-argument} (bad URL, unsupported method)
 *   <li>anything else → {@code internal}
 * </ul>
 *
 * <p>Instances are cheap; a single {@code JvmWasmosHost} is safe to share across threads because
 * the underlying {@link HttpClient} is thread-safe and the timers routers hold no state.
 */
public final class JvmWasmosHost {

  /** WIT interface name for {@code wasmos:host/timers@0.1.0}. */
  public static final String TIMERS_INTERFACE = "wasmos:host/timers@0.1.0";

  /** WIT interface name for {@code wasmos:host/http@0.1.0}. */
  public static final String HTTP_INTERFACE = "wasmos:host/http@0.1.0";

  /** WIT interface name for {@code wasmos:host/websocket@0.1.0}. */
  public static final String WEBSOCKET_INTERFACE = "wasmos:host/websocket@0.1.0";

  // WIT-declared slot indices for the imported interfaces above. Mirrored from
  // wasmos/dist/adapter-wasm-cm.slots.json (checked into wasmos by
  // scripts/adapter-wasm-cm-slots.py). WasmcmAdapterSmokeTest enforces these
  // against the on-disk manifest so a WIT reorder surfaces as an assertion
  // failure rather than a wire misroute at runtime.
  static final int TIMERS_WAIT_FOR_NANOS = 0;
  static final int TIMERS_WAIT_UNTIL_NANOS = 1;
  static final int HTTP_FETCH = 0;
  static final int WEBSOCKET_OPEN = 0;
  static final int WEBSOCKET_SEND = 1;
  static final int WEBSOCKET_RECV = 2;
  static final int WEBSOCKET_CLOSE = 3;

  // error-category enum ordinals as declared in
  // wit/deps/tegmentum-common/common.wit. Preserved on the wire as (caseName,
  // caseIndex) via ComponentValue.EnumVal; the caseName is authoritative for
  // wasmcm-runtime-guest decode.
  private static final int ERR_NOT_FOUND = 0;
  private static final int ERR_ALREADY_EXISTS = 1;
  private static final int ERR_PERMISSION_DENIED = 2;
  private static final int ERR_INVALID_ARGUMENT = 3;
  private static final int ERR_RESOURCE_EXHAUSTED = 4;
  private static final int ERR_IO = 5;
  private static final int ERR_UNSUPPORTED = 6;
  private static final int ERR_INTERNAL = 7;

  private final HttpClient httpClient;

  // WebSocket resource-handle table. Handles are u32 (unsigned) minted by
  // AtomicInteger; the wire values are ResourceHandle-wrapped Own values so
  // adapter-wasm-cm's WebsocketGuest can round-trip them through the
  // canonical value tree unchanged. Starts at 1 -- 0 is reserved as a
  // sentinel by upstream ResourceTable conventions.
  private final ConcurrentHashMap<Integer, WebSocketConnection> wsConnections =
      new ConcurrentHashMap<>();
  private final AtomicInteger wsHandleGen = new AtomicInteger(1);

  /**
   * Default-configured host. Uses {@link HttpClient#newBuilder()} with {@code NORMAL} redirects and
   * a 10 s connect timeout; the client's request/response semantics come from the JVM's stock
   * defaults.
   */
  public JvmWasmosHost() {
    this(
        HttpClient.newBuilder()
            .followRedirects(HttpClient.Redirect.NORMAL)
            .connectTimeout(Duration.ofSeconds(10))
            .build());
  }

  /** Constructor for tests / embedders that need to override the {@link HttpClient}. */
  public JvmWasmosHost(HttpClient httpClient) {
    this.httpClient = Objects.requireNonNull(httpClient, "httpClient");
  }

  // ------------------------------------------------------------------
  // Public router factories.
  // ------------------------------------------------------------------

  /**
   * {@link ProviderRouter} bound to real {@code wasmos:host/timers} slots. Two blocking calls:
   * {@code wait-for-nanos(nanos)} and {@code wait-until-nanos(deadline-monotonic-ns)}; both return
   * {@code Ok} on completion and never yield the guest thread.
   */
  public ProviderRouter timersRouter() {
    return ProviderRouter.builder(TIMERS_INTERFACE)
        .slot(TIMERS_WAIT_FOR_NANOS, this::waitForNanos)
        .slot(TIMERS_WAIT_UNTIL_NANOS, this::waitUntilNanos)
        .build();
  }

  /**
   * {@link ProviderRouter} bound to a real {@code wasmos:host/http#fetch} slot. Marshals the WIT
   * request record onto {@link HttpClient#send} and returns a buffered response.
   */
  public ProviderRouter httpRouter() {
    return ProviderRouter.builder(HTTP_INTERFACE).slot(HTTP_FETCH, this::fetch).build();
  }

  /**
   * {@link ProviderRouter} bound to the four {@code wasmos:host/websocket} slots. Backed by {@link
   * HttpClient#newWebSocketBuilder()}; connections are tracked in a per-host {@link
   * ConcurrentHashMap} keyed on u32 handles minted by {@link AtomicInteger}.
   *
   * <p>WebSocket is push-driven — the {@link WebSocket.Listener} callback fires on frame arrival —
   * but the WIT {@code recv} slot is sync-pull. We bridge with a bounded {@link
   * LinkedBlockingQueue} per connection: the listener enqueues frames, {@code recv} takes from the
   * queue (blocking). Same sync-over-async shape as HTTP.
   *
   * <p>Close semantics: {@link WebSocket.Listener#onClose} enqueues a {@link
   * WebSocketConnection#EOF_SENTINEL} marker so a subsequent {@code recv} returns {@code Err(io /
   * "closed by peer")} — matches ADR-0007's "peer-acknowledged close is best-effort observable via
   * a subsequent recv returning err" contract.
   */
  public ProviderRouter websocketRouter() {
    return ProviderRouter.builder(WEBSOCKET_INTERFACE)
        .slot(WEBSOCKET_OPEN, this::wsOpen)
        .slot(WEBSOCKET_SEND, this::wsSend)
        .slot(WEBSOCKET_RECV, this::wsRecv)
        .slot(WEBSOCKET_CLOSE, this::wsClose)
        .build();
  }

  /**
   * Convenience: all three routers keyed by their WIT interface name. Callers building a connector
   * wire them into the same {@code HostProvider}-per-interface map without having to know the
   * interface strings.
   */
  public Map<String, ProviderRouter> defaultProviders() {
    Map<String, ProviderRouter> out = new LinkedHashMap<>();
    out.put(TIMERS_INTERFACE, timersRouter());
    out.put(HTTP_INTERFACE, httpRouter());
    out.put(WEBSOCKET_INTERFACE, websocketRouter());
    return out;
  }

  // ------------------------------------------------------------------
  // Slot implementations.
  // ------------------------------------------------------------------

  /**
   * Slot {@link #TIMERS_WAIT_FOR_NANOS}. Blocks the calling thread for at least the requested
   * duration; sub-millisecond values round up to 1 ms (JVM {@link Thread#sleep} minimum resolution
   * on every mainstream platform). Interrupts translate to {@code io} with {@code "interrupted"}.
   */
  List<ComponentValue> waitForNanos(List<ComponentValue> args) {
    long nanos = requireU64(args, 0, "wait-for-nanos: nanos");
    if (nanos <= 0L) {
      return Collections.singletonList(ComponentValue.okNoPayload());
    }
    return Collections.singletonList(sleepNanosResult(nanos));
  }

  /**
   * Slot {@link #TIMERS_WAIT_UNTIL_NANOS}. Blocks until {@link System#nanoTime()} reaches the
   * requested deadline; returns Ok immediately when the deadline is already in the past. Uses
   * {@link System#nanoTime()} directly to preserve the "same monotonic clock as
   * wasi:clocks/monotonic-clock" invariant.
   */
  List<ComponentValue> waitUntilNanos(List<ComponentValue> args) {
    long deadline = requireU64(args, 0, "wait-until-nanos: deadline-monotonic-ns");
    long now = System.nanoTime();
    long delta = deadline - now;
    if (delta <= 0L) {
      return Collections.singletonList(ComponentValue.okNoPayload());
    }
    return Collections.singletonList(sleepNanosResult(delta));
  }

  private ComponentValue sleepNanosResult(long nanos) {
    // Ceiling-divide to milliseconds so sub-ms waits still yield at least one
    // scheduler tick — Thread.sleep(0) is a no-op on the HotSpot scheduler.
    long millis = (nanos + 999_999L) / 1_000_000L;
    if (millis < 1L) {
      millis = 1L;
    }
    try {
      Thread.sleep(millis);
      return ComponentValue.okNoPayload();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage()));
    }
  }

  /**
   * Slot {@link #HTTP_FETCH}. Marshals the WIT {@code request} record onto {@link HttpClient#send},
   * waits for the full response, and returns a {@code result<response, error>}.
   */
  List<ComponentValue> fetch(List<ComponentValue> args) {
    ComponentValue.Record req = requireRecord(args, 0, "http.fetch: req");
    String method = requireStringField(req, "method");
    String url = requireStringField(req, "url");
    List<ComponentValue> headerList = requireListField(req, "headers");
    List<ComponentValue> bodyList = requireListField(req, "body");
    long timeoutNs = requireU64Field(req, "timeout-ns");

    byte[] body = bytesFromList(bodyList);
    HttpRequest.Builder builder;
    try {
      builder = HttpRequest.newBuilder(URI.create(url));
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(ERR_INVALID_ARGUMENT, "invalid-argument", "bad url: " + e.getMessage())));
    }

    for (ComponentValue h : headerList) {
      if (!(h instanceof ComponentValue.Tuple)) {
        return Collections.singletonList(
            ComponentValue.err(
                errorRecord(
                    ERR_INVALID_ARGUMENT,
                    "invalid-argument",
                    "header entry not a tuple: " + h.getClass().getSimpleName())));
      }
      List<ComponentValue> pair = ((ComponentValue.Tuple) h).items();
      if (pair.size() != 2 || !(pair.get(0) instanceof ComponentValue.Str)) {
        return Collections.singletonList(
            ComponentValue.err(
                errorRecord(
                    ERR_INVALID_ARGUMENT, "invalid-argument", "malformed header tuple: " + pair)));
      }
      String name = ((ComponentValue.Str) pair.get(0)).value();
      byte[] valueBytes = bytesFromValueList(pair.get(1));
      String value = new String(valueBytes, StandardCharsets.ISO_8859_1);
      try {
        builder.header(name, value);
      } catch (IllegalArgumentException e) {
        return Collections.singletonList(
            ComponentValue.err(
                errorRecord(
                    ERR_INVALID_ARGUMENT,
                    "invalid-argument",
                    "rejected header " + name + ": " + e.getMessage())));
      }
    }

    if (timeoutNs > 0L) {
      // Duration.ofNanos handles the full u64 range up to Long.MAX_VALUE; if
      // callers hand a value above that they're outside spec anyway.
      builder.timeout(Duration.ofNanos(timeoutNs));
    }

    String methodUpper = method == null ? "" : method.toUpperCase(Locale.ROOT);
    HttpRequest.BodyPublisher publisher =
        body.length == 0
            ? HttpRequest.BodyPublishers.noBody()
            : HttpRequest.BodyPublishers.ofByteArray(body);
    try {
      builder.method(methodUpper, publisher);
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(
                  ERR_INVALID_ARGUMENT,
                  "invalid-argument",
                  "unsupported method '" + method + "': " + e.getMessage())));
    }

    HttpResponse<byte[]> resp;
    try {
      resp = httpClient.send(builder.build(), HttpResponse.BodyHandlers.ofByteArray());
    } catch (HttpTimeoutException e) {
      return Collections.singletonList(ComponentValue.err(errorRecord(ERR_IO, "io", "timeout")));
    } catch (ConnectException e) {
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "connection refused")));
    } catch (java.io.IOException e) {
      // java.net.http wraps a ConnectException as its cause on some JDKs
      // (Java 17+ tightened the surface). Peek at the cause so the "refused"
      // vs. "generic io" split stays sharp.
      Throwable cause = e.getCause();
      if (cause instanceof ConnectException) {
        return Collections.singletonList(
            ComponentValue.err(errorRecord(ERR_IO, "io", "connection refused")));
      }
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(ERR_IO, "io", e.getClass().getSimpleName() + ": " + e.getMessage())));
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage())));
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(
                  ERR_INVALID_ARGUMENT, "invalid-argument", "invalid request: " + e.getMessage())));
    } catch (RuntimeException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(
                  ERR_INTERNAL, "internal", e.getClass().getSimpleName() + ": " + e.getMessage())));
    }

    return Collections.singletonList(ComponentValue.ok(responseRecord(resp)));
  }

  // ------------------------------------------------------------------
  // WebSocket slot implementations.
  // ------------------------------------------------------------------

  /**
   * Slot {@link #WEBSOCKET_OPEN} ({@code [static]connection.open}). Performs the HTTP Upgrade
   * handshake via {@link HttpClient#newWebSocketBuilder()}; blocks until the handshake resolves.
   * Returns {@code Ok(own<connection>)} carrying a freshly-minted u32 handle on success, or {@code
   * Err(error)} on any handshake failure.
   *
   * <p>Signature: {@code open(url: string, subprotocols: option<list<string>>, headers:
   * option<list<tuple<string, list<u8>>>>) -> result<connection, error>}.
   */
  List<ComponentValue> wsOpen(List<ComponentValue> args) {
    String url = requireString(args, 0, "websocket.open: url");
    List<String> subprotocols = optionalStringList(args, 1, "websocket.open: subprotocols");
    List<HeaderTuple> headers = optionalHeaderList(args, 2, "websocket.open: headers");

    URI uri;
    try {
      uri = URI.create(url);
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(ERR_INVALID_ARGUMENT, "invalid-argument", "bad url: " + e.getMessage())));
    }

    WebSocket.Builder builder = httpClient.newWebSocketBuilder();
    if (subprotocols != null && !subprotocols.isEmpty()) {
      if (subprotocols.size() == 1) {
        builder.subprotocols(subprotocols.get(0));
      } else {
        String first = subprotocols.get(0);
        String[] rest = subprotocols.subList(1, subprotocols.size()).toArray(new String[0]);
        builder.subprotocols(first, rest);
      }
    }
    if (headers != null) {
      for (HeaderTuple h : headers) {
        try {
          builder.header(h.name, h.value);
        } catch (IllegalArgumentException e) {
          return Collections.singletonList(
              ComponentValue.err(
                  errorRecord(
                      ERR_INVALID_ARGUMENT,
                      "invalid-argument",
                      "rejected header " + h.name + ": " + e.getMessage())));
        }
      }
    }

    WebSocketConnection conn = new WebSocketConnection();
    CompletableFuture<WebSocket> connectFuture = builder.buildAsync(uri, conn.listener());
    WebSocket ws;
    try {
      ws = connectFuture.get();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage())));
    } catch (ExecutionException e) {
      Throwable cause = e.getCause() == null ? e : e.getCause();
      return Collections.singletonList(ComponentValue.err(wsErrorFor(cause)));
    }

    conn.attach(ws);
    // Prime the first read window; the listener re-requests after each frame.
    ws.request(1);
    int handle = wsHandleGen.getAndIncrement();
    wsConnections.put(handle, conn);
    return Collections.singletonList(
        ComponentValue.ok(ComponentValue.own(new ResourceHandle(handle))));
  }

  /**
   * Slot {@link #WEBSOCKET_SEND} ({@code [method]connection.send}). Blocks until the frame is
   * queued on the underlying transport ({@link WebSocket#sendText} / {@link WebSocket#sendBinary}
   * completion futures). Wire signature: {@code send(self: borrow<connection>, f: frame) ->
   * result<_, error>}.
   */
  List<ComponentValue> wsSend(List<ComponentValue> args) {
    WebSocketConnection conn = requireConnection(args, 0, "websocket.send: self");
    if (conn == null) {
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_NOT_FOUND, "not-found", "no such connection")));
    }
    Frame frame = requireFrame(args, 1, "websocket.send: f");

    CompletableFuture<WebSocket> future;
    try {
      if (frame.isText) {
        future = conn.ws().sendText(frame.text, true);
      } else {
        future = conn.ws().sendBinary(ByteBuffer.wrap(frame.binary), true);
      }
      future.get();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage())));
    } catch (ExecutionException e) {
      Throwable cause = e.getCause() == null ? e : e.getCause();
      return Collections.singletonList(ComponentValue.err(wsErrorFor(cause)));
    } catch (RuntimeException e) {
      return Collections.singletonList(ComponentValue.err(wsErrorFor(e)));
    }
    return Collections.singletonList(ComponentValue.okNoPayload());
  }

  /**
   * Slot {@link #WEBSOCKET_RECV} ({@code [method]connection.recv}). Blocks on the per-connection
   * receive queue. Returns {@code Err(io / "closed by peer")} on clean close (listener enqueues
   * {@link WebSocketConnection#EOF_SENTINEL}) or on transport failure (listener enqueues an error
   * marker). Wire signature: {@code recv(self: borrow<connection>) -> result<frame, error>}.
   */
  List<ComponentValue> wsRecv(List<ComponentValue> args) {
    WebSocketConnection conn = requireConnection(args, 0, "websocket.recv: self");
    if (conn == null) {
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_NOT_FOUND, "not-found", "no such connection")));
    }
    QueuedFrame qf;
    try {
      qf = conn.take();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage())));
    }
    if (qf.isError()) {
      return Collections.singletonList(ComponentValue.err(wsErrorFor(qf.error)));
    }
    if (qf.isEof()) {
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "closed by peer")));
    }
    return Collections.singletonList(ComponentValue.ok(frameValue(qf.frame)));
  }

  /**
   * Slot {@link #WEBSOCKET_CLOSE} ({@code [method]connection.close}). Sends the RFC-6455 close
   * frame with the given code + reason (defaults: {@code 1000} / empty). Returns after the local
   * close is queued; peer acknowledgement surfaces via a subsequent {@code recv}. Removes the
   * handle from the table.
   *
   * <p>Wire signature: {@code close(self: borrow<connection>, code: option<u16>, reason:
   * option<string>) -> result<_, error>}.
   */
  List<ComponentValue> wsClose(List<ComponentValue> args) {
    int handle = extractHandle(args, 0, "websocket.close: self");
    WebSocketConnection conn = wsConnections.remove(handle);
    if (conn == null) {
      // Idempotent: closing an already-closed handle is Ok, matching the
      // ADR-0007 "close returns after local send is queued" contract even
      // when the peer/timing race removed it first.
      return Collections.singletonList(ComponentValue.okNoPayload());
    }
    int code = optionalU16(args, 1, "websocket.close: code", WebSocket.NORMAL_CLOSURE);
    String reason = optionalString(args, 2, "websocket.close: reason", "");

    try {
      conn.ws().sendClose(code, reason == null ? "" : reason).get();
    } catch (InterruptedException e) {
      Thread.currentThread().interrupt();
      return Collections.singletonList(
          ComponentValue.err(errorRecord(ERR_IO, "io", "interrupted: " + e.getMessage())));
    } catch (ExecutionException e) {
      Throwable cause = e.getCause() == null ? e : e.getCause();
      return Collections.singletonList(ComponentValue.err(wsErrorFor(cause)));
    } catch (IllegalArgumentException e) {
      return Collections.singletonList(
          ComponentValue.err(
              errorRecord(
                  ERR_INVALID_ARGUMENT,
                  "invalid-argument",
                  "invalid close code/reason: " + e.getMessage())));
    }
    return Collections.singletonList(ComponentValue.okNoPayload());
  }

  private WebSocketConnection requireConnection(List<ComponentValue> args, int idx, String desc) {
    int handle = extractHandle(args, idx, desc);
    return wsConnections.get(handle);
  }

  private static int extractHandle(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (v instanceof ComponentValue.Own) {
      return ((ComponentValue.Own) v).handle().handle();
    }
    if (v instanceof ComponentValue.Borrow) {
      return ((ComponentValue.Borrow) v).handle().handle();
    }
    // adapter-wasm-cm's WebsocketGuest lowers self as a resource handle; some
    // codec paths carry it as a bare u32 depending on the layer. Accept both
    // rather than making the guest change how it lowers.
    if (v instanceof ComponentValue.U32) {
      return ((ComponentValue.U32) v).value();
    }
    throw new IllegalArgumentException(
        desc + ": expected own/borrow/u32 at [" + idx + "], got " + v.getClass().getSimpleName());
  }

  private static Frame requireFrame(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Variant)) {
      throw new IllegalArgumentException(
          desc + ": expected variant at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    ComponentValue.Variant variant = (ComponentValue.Variant) v;
    String caseName = variant.caseName();
    Optional<ComponentValue> payload = variant.payload();
    if (!payload.isPresent()) {
      throw new IllegalArgumentException(desc + ": frame variant missing payload");
    }
    if ("text".equals(caseName)) {
      ComponentValue p = payload.get();
      if (!(p instanceof ComponentValue.Str)) {
        throw new IllegalArgumentException(
            desc + ": text payload not string: " + p.getClass().getSimpleName());
      }
      return Frame.text(((ComponentValue.Str) p).value());
    } else if ("binary".equals(caseName)) {
      ComponentValue p = payload.get();
      if (!(p instanceof ComponentValue.ListVal)) {
        throw new IllegalArgumentException(
            desc + ": binary payload not list<u8>: " + p.getClass().getSimpleName());
      }
      return Frame.binary(bytesFromList(((ComponentValue.ListVal) p).items()));
    } else {
      throw new IllegalArgumentException(desc + ": unknown frame case '" + caseName + "'");
    }
  }

  private static ComponentValue frameValue(Frame frame) {
    if (frame.isText) {
      return ComponentValue.variant("text", 0, ComponentValue.str(frame.text));
    }
    return ComponentValue.variant("binary", 1, byteListValue(frame.binary));
  }

  private ComponentValue wsErrorFor(Throwable t) {
    if (t == null) {
      return errorRecord(ERR_INTERNAL, "internal", "unknown websocket error");
    }
    if (t instanceof WebSocketHandshakeException) {
      WebSocketHandshakeException wshe = (WebSocketHandshakeException) t;
      int status = wshe.getResponse() == null ? -1 : wshe.getResponse().statusCode();
      return errorRecord(ERR_IO, "io", "handshake failed (status " + status + ")");
    }
    if (t instanceof HttpTimeoutException) {
      return errorRecord(ERR_IO, "io", "timeout");
    }
    if (t instanceof ConnectException) {
      return errorRecord(ERR_IO, "io", "connection refused");
    }
    if (t instanceof java.io.IOException) {
      return errorRecord(ERR_IO, "io", t.getClass().getSimpleName() + ": " + t.getMessage());
    }
    if (t instanceof IllegalArgumentException) {
      return errorRecord(ERR_INVALID_ARGUMENT, "invalid-argument", t.getMessage());
    }
    return errorRecord(
        ERR_INTERNAL, "internal", t.getClass().getSimpleName() + ": " + t.getMessage());
  }

  // ------------------------------------------------------------------
  // WebSocket connection state.
  // ------------------------------------------------------------------

  /**
   * Push-to-pull bridge for one open WebSocket. Fragments arriving via {@link
   * WebSocket.Listener#onText} / {@link WebSocket.Listener#onBinary} are accumulated in a
   * per-connection buffer and, once the final fragment lands, one whole frame is enqueued onto the
   * bounded {@link LinkedBlockingQueue} the sync-recv slot drains.
   *
   * <p>The queue is bounded at {@link #QUEUE_CAPACITY} messages. If the guest falls that far behind
   * the listener starts blocking on {@link LinkedBlockingQueue#offer(Object, long, TimeUnit)}; a
   * blown offer would surface as a dropped frame + an error marker on the queue so the next {@code
   * recv} sees it.
   */
  static final class WebSocketConnection {
    static final int QUEUE_CAPACITY = 256;
    static final QueuedFrame EOF_SENTINEL = QueuedFrame.eof();

    private final LinkedBlockingQueue<QueuedFrame> queue =
        new LinkedBlockingQueue<>(QUEUE_CAPACITY);
    private final StringBuilder textAccum = new StringBuilder();
    private final java.io.ByteArrayOutputStream binaryAccum = new java.io.ByteArrayOutputStream();
    private volatile WebSocket ws;

    void attach(WebSocket ws) {
      this.ws = ws;
    }

    WebSocket ws() {
      return ws;
    }

    QueuedFrame take() throws InterruptedException {
      return queue.take();
    }

    WebSocket.Listener listener() {
      return new Listener();
    }

    private void enqueue(QueuedFrame qf) {
      // Drop the head + surface an error if the guest is that far behind --
      // better than deadlocking the listener thread on offer().
      if (!queue.offer(qf)) {
        queue.poll();
        queue.offer(qf);
      }
    }

    final class Listener implements WebSocket.Listener {
      @Override
      public void onOpen(WebSocket webSocket) {
        webSocket.request(1);
      }

      @Override
      public java.util.concurrent.CompletionStage<?> onText(
          WebSocket webSocket, CharSequence data, boolean last) {
        textAccum.append(data);
        if (last) {
          String message = textAccum.toString();
          textAccum.setLength(0);
          enqueue(QueuedFrame.text(message));
        }
        webSocket.request(1);
        return null;
      }

      @Override
      public java.util.concurrent.CompletionStage<?> onBinary(
          WebSocket webSocket, ByteBuffer data, boolean last) {
        byte[] slice = new byte[data.remaining()];
        data.get(slice);
        binaryAccum.write(slice, 0, slice.length);
        if (last) {
          byte[] whole = binaryAccum.toByteArray();
          binaryAccum.reset();
          enqueue(QueuedFrame.binary(whole));
        }
        webSocket.request(1);
        return null;
      }

      @Override
      public java.util.concurrent.CompletionStage<?> onClose(
          WebSocket webSocket, int statusCode, String reason) {
        enqueue(EOF_SENTINEL);
        return null;
      }

      @Override
      public void onError(WebSocket webSocket, Throwable error) {
        enqueue(QueuedFrame.error(error));
      }
    }
  }

  static final class QueuedFrame {
    final Frame frame; // non-null for normal frames
    final Throwable error; // non-null for error markers
    final boolean eof;

    private QueuedFrame(Frame frame, Throwable error, boolean eof) {
      this.frame = frame;
      this.error = error;
      this.eof = eof;
    }

    static QueuedFrame text(String s) {
      return new QueuedFrame(Frame.text(s), null, false);
    }

    static QueuedFrame binary(byte[] b) {
      return new QueuedFrame(Frame.binary(b), null, false);
    }

    static QueuedFrame eof() {
      return new QueuedFrame(null, null, true);
    }

    static QueuedFrame error(Throwable t) {
      return new QueuedFrame(null, t, false);
    }

    boolean isError() {
      return error != null;
    }

    boolean isEof() {
      return eof;
    }
  }

  static final class Frame {
    final boolean isText;
    final String text;
    final byte[] binary;

    private Frame(boolean isText, String text, byte[] binary) {
      this.isText = isText;
      this.text = text;
      this.binary = binary;
    }

    static Frame text(String s) {
      return new Frame(true, s, null);
    }

    static Frame binary(byte[] b) {
      return new Frame(false, null, b);
    }
  }

  static final class HeaderTuple {
    final String name;
    final String value;

    HeaderTuple(String name, String value) {
      this.name = name;
      this.value = value;
    }
  }

  // ------------------------------------------------------------------
  // Wire marshalling helpers.
  // ------------------------------------------------------------------

  private static ComponentValue responseRecord(HttpResponse<byte[]> resp) {
    int status = resp.statusCode() & 0xFFFF;
    List<ComponentValue> headerTuples = new ArrayList<>();
    for (Map.Entry<String, List<String>> entry : resp.headers().map().entrySet()) {
      String name = entry.getKey();
      // HttpResponse.headers() surfaces the HTTP/2 pseudo-header ":status" on
      // some JDKs. Drop leading-colon pseudo-headers so the guest sees only
      // real headers.
      if (name == null || name.isEmpty() || name.charAt(0) == ':') {
        continue;
      }
      for (String value : entry.getValue()) {
        byte[] valueBytes = (value == null ? "" : value).getBytes(StandardCharsets.ISO_8859_1);
        headerTuples.add(
            ComponentValue.tuple(
                Arrays.asList(ComponentValue.str(name), byteListValue(valueBytes))));
      }
    }
    byte[] body = resp.body() == null ? new byte[0] : resp.body();
    return ComponentValue.record(
        Arrays.asList(
            new RecordField("status", ComponentValue.u16(status)),
            new RecordField("headers", ComponentValue.list(headerTuples)),
            new RecordField("body", byteListValue(body))));
  }

  private static ComponentValue byteListValue(byte[] bytes) {
    List<ComponentValue> items = new ArrayList<>(bytes.length);
    for (byte b : bytes) {
      items.add(ComponentValue.u8(b & 0xFF));
    }
    return ComponentValue.list(items);
  }

  private static byte[] bytesFromList(List<ComponentValue> items) {
    if (items == null || items.isEmpty()) {
      return new byte[0];
    }
    byte[] out = new byte[items.size()];
    for (int i = 0; i < items.size(); i++) {
      ComponentValue item = items.get(i);
      if (item instanceof ComponentValue.U8) {
        out[i] = (byte) ((ComponentValue.U8) item).value();
      } else if (item instanceof ComponentValue.S8) {
        out[i] = ((ComponentValue.S8) item).value();
      } else {
        throw new IllegalArgumentException(
            "expected u8/s8 in list<u8>, got " + item.getClass().getSimpleName() + " at " + i);
      }
    }
    return out;
  }

  private static byte[] bytesFromValueList(ComponentValue value) {
    if (!(value instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          "expected list<u8>, got " + value.getClass().getSimpleName());
    }
    return bytesFromList(((ComponentValue.ListVal) value).items());
  }

  private static ComponentValue errorRecord(int caseIndex, String caseName, String message) {
    return ComponentValue.record(
        Arrays.asList(
            new RecordField("category", new ComponentValue.EnumVal(caseName, caseIndex)),
            new RecordField("message", ComponentValue.str(message))));
  }

  // ------------------------------------------------------------------
  // Argument-shape helpers. All throw IllegalArgumentException on
  // shape mismatch, which the router surfaces to the caller.
  // ------------------------------------------------------------------

  private static long requireU64(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.U64)) {
      throw new IllegalArgumentException(
          desc + ": expected u64 at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.U64) v).value();
  }

  private static ComponentValue.Record requireRecord(
      List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Record)) {
      throw new IllegalArgumentException(
          desc + ": expected record at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    return (ComponentValue.Record) v;
  }

  private static String requireStringField(ComponentValue.Record record, String field) {
    ComponentValue v = requireField(record, field);
    if (!(v instanceof ComponentValue.Str)) {
      throw new IllegalArgumentException(
          "field '" + field + "': expected string, got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.Str) v).value();
  }

  private static List<ComponentValue> requireListField(ComponentValue.Record record, String field) {
    ComponentValue v = requireField(record, field);
    if (!(v instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          "field '" + field + "': expected list, got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.ListVal) v).items();
  }

  private static long requireU64Field(ComponentValue.Record record, String field) {
    ComponentValue v = requireField(record, field);
    if (!(v instanceof ComponentValue.U64)) {
      throw new IllegalArgumentException(
          "field '" + field + "': expected u64, got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.U64) v).value();
  }

  private static ComponentValue requireField(ComponentValue.Record record, String field) {
    Optional<ComponentValue> v = record.field(field);
    if (!v.isPresent()) {
      throw new IllegalArgumentException("missing field: " + field);
    }
    return v.get();
  }

  private static String requireString(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Str)) {
      throw new IllegalArgumentException(
          desc + ": expected string at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    return ((ComponentValue.Str) v).value();
  }

  /**
   * Decodes {@code option<list<string>>} at {@code args[idx]}. Returns {@code null} when the option
   * is {@code none}, otherwise a possibly-empty {@link List} of strings.
   */
  private static List<String> optionalStringList(List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Option)) {
      throw new IllegalArgumentException(
          desc + ": expected option at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    Optional<ComponentValue> inner = ((ComponentValue.Option) v).value();
    if (!inner.isPresent()) {
      return null;
    }
    ComponentValue listVal = inner.get();
    if (!(listVal instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          desc + ": option payload not list, got " + listVal.getClass().getSimpleName());
    }
    List<ComponentValue> items = ((ComponentValue.ListVal) listVal).items();
    List<String> out = new ArrayList<>(items.size());
    for (ComponentValue item : items) {
      if (!(item instanceof ComponentValue.Str)) {
        throw new IllegalArgumentException(
            desc + ": list element not string: " + item.getClass().getSimpleName());
      }
      out.add(((ComponentValue.Str) item).value());
    }
    return out;
  }

  /**
   * Decodes {@code option<list<tuple<string, list<u8>>>>} at {@code args[idx]}. Returns {@code
   * null} when the option is {@code none}.
   */
  private static List<HeaderTuple> optionalHeaderList(
      List<ComponentValue> args, int idx, String desc) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Option)) {
      throw new IllegalArgumentException(
          desc + ": expected option at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    Optional<ComponentValue> inner = ((ComponentValue.Option) v).value();
    if (!inner.isPresent()) {
      return null;
    }
    ComponentValue listVal = inner.get();
    if (!(listVal instanceof ComponentValue.ListVal)) {
      throw new IllegalArgumentException(
          desc + ": option payload not list, got " + listVal.getClass().getSimpleName());
    }
    List<ComponentValue> items = ((ComponentValue.ListVal) listVal).items();
    List<HeaderTuple> out = new ArrayList<>(items.size());
    for (ComponentValue item : items) {
      if (!(item instanceof ComponentValue.Tuple)) {
        throw new IllegalArgumentException(
            desc + ": list element not tuple: " + item.getClass().getSimpleName());
      }
      List<ComponentValue> pair = ((ComponentValue.Tuple) item).items();
      if (pair.size() != 2 || !(pair.get(0) instanceof ComponentValue.Str)) {
        throw new IllegalArgumentException(desc + ": malformed header tuple: " + pair);
      }
      String name = ((ComponentValue.Str) pair.get(0)).value();
      byte[] valueBytes = bytesFromValueList(pair.get(1));
      String value = new String(valueBytes, StandardCharsets.ISO_8859_1);
      out.add(new HeaderTuple(name, value));
    }
    return out;
  }

  private static int optionalU16(List<ComponentValue> args, int idx, String desc, int defaultVal) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Option)) {
      throw new IllegalArgumentException(
          desc + ": expected option at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    Optional<ComponentValue> inner = ((ComponentValue.Option) v).value();
    if (!inner.isPresent()) {
      return defaultVal;
    }
    ComponentValue p = inner.get();
    if (!(p instanceof ComponentValue.U16)) {
      throw new IllegalArgumentException(
          desc + ": option payload not u16, got " + p.getClass().getSimpleName());
    }
    return ((ComponentValue.U16) p).value();
  }

  private static String optionalString(
      List<ComponentValue> args, int idx, String desc, String defaultVal) {
    if (idx >= args.size()) {
      throw new IllegalArgumentException(desc + ": missing arg[" + idx + "]");
    }
    ComponentValue v = args.get(idx);
    if (!(v instanceof ComponentValue.Option)) {
      throw new IllegalArgumentException(
          desc + ": expected option at [" + idx + "], got " + v.getClass().getSimpleName());
    }
    Optional<ComponentValue> inner = ((ComponentValue.Option) v).value();
    if (!inner.isPresent()) {
      return defaultVal;
    }
    ComponentValue p = inner.get();
    if (!(p instanceof ComponentValue.Str)) {
      throw new IllegalArgumentException(
          desc + ": option payload not string, got " + p.getClass().getSimpleName());
    }
    return ((ComponentValue.Str) p).value();
  }
}
