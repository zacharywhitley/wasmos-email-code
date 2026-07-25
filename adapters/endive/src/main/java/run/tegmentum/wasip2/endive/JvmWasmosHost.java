package run.tegmentum.wasip2.endive;

import java.net.ConnectException;
import java.net.URI;
import java.net.http.HttpClient;
import java.net.http.HttpRequest;
import java.net.http.HttpResponse;
import java.net.http.HttpTimeoutException;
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
import run.tegmentum.wasip2.endive.wasmcm.ComponentValue;
import run.tegmentum.wasip2.endive.wasmcm.RecordField;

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

  // WIT-declared slot indices for the imported interfaces above. Mirrored from
  // wasmos/dist/adapter-wasm-cm.slots.json (checked into wasmos by
  // scripts/adapter-wasm-cm-slots.py). WasmcmAdapterSmokeTest enforces these
  // against the on-disk manifest so a WIT reorder surfaces as an assertion
  // failure rather than a wire misroute at runtime.
  static final int TIMERS_WAIT_FOR_NANOS = 0;
  static final int TIMERS_WAIT_UNTIL_NANOS = 1;
  static final int HTTP_FETCH = 0;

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
   * Convenience: both routers keyed by their WIT interface name. Callers building a connector wire
   * both into the same {@code HostProvider}-per-interface map without having to know the interface
   * strings.
   */
  public Map<String, ProviderRouter> defaultProviders() {
    Map<String, ProviderRouter> out = new LinkedHashMap<>();
    out.put(TIMERS_INTERFACE, timersRouter());
    out.put(HTTP_INTERFACE, httpRouter());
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
}
