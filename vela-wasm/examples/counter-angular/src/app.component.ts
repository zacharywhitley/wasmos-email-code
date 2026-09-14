// Counter demo — Angular skin. Same wasm component as the other
// counter examples; only the framework layer differs. Uses
// standalone components + signals + zoneless change detection
// (Angular 18+ path).
//
// The visible counter subtree is patcher-owned (DomPatcher.mount
// on the `#rootEl` div); Angular signals track the side-channel
// state (session, version, last-command label, status) and drive
// the DomPatcher lifecycle.

import {
    ChangeDetectionStrategy,
    Component,
    DestroyRef,
    effect,
    ElementRef,
    inject,
    signal,
    ViewChild,
} from "@angular/core";
import { WasmosSessionService } from "@wasmos/angular";
import { DomPatcher } from "@wasmos/dom-patcher";
import { startPump } from "@wasmos/elena";

@Component({
    selector: "app-root",
    standalone: true,
    changeDetection: ChangeDetectionStrategy.OnPush,
    template: `
        <div>
            <h1>WasmOS counter (Angular)</h1>
            <p>Same wasm component as <code>examples/counter</code>. Different framework skin.</p>
            @if (error()) {
                <div style="color: red">
                    boot failed: {{ errorText() }}
                </div>
            }
            <div #rootEl data-testid="counter-root"></div>
            <div class="controls">
                <button
                    data-testid="btn-decrement"
                    [disabled]="!ready()"
                    (click)="dispatch('decrement', -1, '-1')">Decrement</button>
                <button
                    data-testid="btn-increment"
                    [disabled]="!ready()"
                    (click)="dispatch('increment', 1, '+1')">Increment</button>
                <button
                    data-testid="btn-reset"
                    [disabled]="!ready()"
                    (click)="dispatch('reset', 0, 'reset')">Reset</button>
            </div>
            <dl>
                <dt>view-id</dt><dd data-testid="view-id">{{ viewId() }}</dd>
                <dt>version</dt><dd data-testid="version">{{ version() }}</dd>
                <dt>last command</dt><dd data-testid="last-command">{{ lastLabel() }}</dd>
            </dl>
            <p data-testid="status">{{ status() }}</p>
        </div>
    `,
})
export class AppComponent {
    private readonly svc = inject(WasmosSessionService);
    private readonly destroyRef = inject(DestroyRef);

    @ViewChild("rootEl", { static: true })
    private rootEl!: ElementRef<HTMLDivElement>;

    private readonly ref = this.svc.mount({
        component: "counter",
        projection: "counter",
        parameters: { initial: "0" },
    });

    // Re-export the ref's signals as component-scoped signals so the
    // template can read them without any extra wrapping.
    protected readonly session = this.ref.session;
    protected readonly ready = this.ref.ready;
    protected readonly error = this.ref.error;
    protected readonly version = signal<number>(0);
    protected readonly lastLabel = signal<string>("");
    protected readonly status = signal<string>("booting…");

    protected readonly viewId = () => this.session()?.viewId ?? "—";
    protected readonly errorText = () => {
        const e = this.error();
        if (!e) return "";
        return e instanceof Error ? e.message : String(e);
    };

    private patcher: DomPatcher | null = null;
    private pumpAbort: AbortController | null = null;
    private pendingLabel: string | null = null;

    constructor() {
        // Effect fires whenever `session()` transitions from null to
        // a live ref. Sets up the DomPatcher + patch pump once.
        effect(() => {
            const sess = this.session();
            if (!sess || this.patcher) return;
            void this.mountPatcher(sess);
        });
        this.destroyRef.onDestroy(() => {
            this.pumpAbort?.abort();
            this.patcher?.teardown();
        });
    }

    private async mountPatcher(sess: NonNullable<ReturnType<typeof this.session>>) {
        const snapshot = await sess.snapshot();
        const host = this.rootEl.nativeElement;
        this.patcher = DomPatcher.mount(host, snapshot);
        const original = this.patcher.applyPatch.bind(this.patcher);
        this.patcher.applyPatch = (patch) => {
            const result = original(patch);
            if (result.ok) {
                this.version.set(Number(patch.toVersion));
                if (this.pendingLabel !== null) {
                    const val =
                        host.querySelector('[data-wasmos-node="counter:display"]')?.textContent ??
                        "?";
                    this.lastLabel.set(`${this.pendingLabel} → ${val}`);
                    this.pendingLabel = null;
                }
                this.status.set("ready");
            }
            return result;
        };
        this.pumpAbort = new AbortController();
        void startPump(
            sess,
            this.patcher,
            this.pumpAbort.signal,
            (r) => this.status.set(`patch rejected: ${r.kind}`),
            (e) => this.status.set(`patch pump error: ${e && (e as Error).message ? (e as Error).message : String(e)}`),
        );
        document.documentElement.setAttribute("data-wasmos-ready", "");
    }

    protected async dispatch(name: string, byValue: number, label: string): Promise<void> {
        const sess = this.session();
        if (!sess) return;
        this.pendingLabel = label;
        // For reset the payload field is `to`; for inc/dec it's `by`.
        const fieldName = name === "reset" ? "to" : "by";
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        const val = BigInt(name === "decrement" ? Math.abs(byValue) : byValue);
        const result = await sess.command({
            view: sess.viewId,
            name,
            target: undefined,
            payload: [{ name: fieldName, value: { tag: "integer", val } }],
            expectedVersion: undefined,
            idempotencyKey: crypto.randomUUID(),
        });
        if (result.tag !== "accepted") {
            this.status.set(`command ${name} ${result.tag}`);
            this.pendingLabel = null;
        }
    }
}
