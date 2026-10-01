/**
 * `wasmos:browser-fetch` — HTTP via browser `fetch`.
 *
 * Spec: wit/browser-primitives/fetch.wit.
 * Scope decision: chunked read via response-handle resource
 * (design-decisions § 2).
 *
 * Phase 2.6 scope; shipped here now so the primitives surface is
 * complete.  No cognition workload exercises wasi:http today, so
 * this stays untested beyond unit roundtrips until the wasi-browser-
 * http Rust component lands.
 */

import { decodeFrame, encodeFrame } from '@wasmos/codec'
import type { ComponentValue } from '@wasmos/codec'
import type { WasmcmRegistration, WasmcmRouter } from './types.js'

const INTERFACE_NAME = 'wasmos:browser/fetch@0.1.0'

export class FetchError extends Error {
  readonly kind: 'network-error' | 'invalid-arg' | 'bad-handle'
  readonly detail: string
  constructor(kind: FetchError['kind'], detail: string) {
    super(detail)
    this.name = 'FetchError'
    this.kind = kind
    this.detail = detail
  }
}

const ERROR_CODE_TAGS: readonly FetchError['kind'][] = [
  'network-error',
  'invalid-arg',
  'bad-handle',
]

interface ResponseState {
  reader: ReadableStreamDefaultReader<Uint8Array>
  controller: AbortController
  info: { status: number; headers: [string, string][] }
  closed: boolean
}

function errorToVariant(e: FetchError): ComponentValue {
  const idx = ERROR_CODE_TAGS.indexOf(e.kind)
  const payload: ComponentValue | null = e.kind === 'network-error'
    ? { tag: 'string', val: e.detail }
    : null
  return {
    tag: 'variant',
    caseIndex: idx >= 0 ? idx : 0,
    caseName: e.kind,
    payload,
  }
}

function extractString(arg: ComponentValue | undefined): string {
  return arg?.tag === 'string' ? arg.val : ''
}

function extractHeaderMap(arg: ComponentValue | undefined): [string, string][] {
  if (arg?.tag !== 'list') return []
  return arg.items.map((pair) => {
    if (pair.tag !== 'tuple' || pair.items.length !== 2) return ['', '']
    return [extractString(pair.items[0]), extractString(pair.items[1])] as [string, string]
  })
}

function extractBytes(arg: ComponentValue | undefined): Uint8Array {
  if (!arg || arg.tag !== 'list') return new Uint8Array()
  return new Uint8Array(arg.items.map((it) => (it as { val: number }).val & 0xff))
}

function extractU64(arg: ComponentValue | undefined): bigint {
  if (!arg) return 0n
  if (arg.tag === 'u64' || arg.tag === 's64') return arg.val
  if ('val' in arg) {
    const v = (arg as { val: unknown }).val
    if (typeof v === 'bigint') return v
    if (typeof v === 'number') return BigInt(v)
  }
  return 0n
}

function extractHandle(arg: ComponentValue | undefined): number {
  if (!arg) return 0
  if (arg.tag === 'own' || arg.tag === 'borrow') return arg.handle
  return 0
}

function bytesToListU8(bytes: Uint8Array): ComponentValue {
  return {
    tag: 'list',
    items: Array.from(bytes, (b) => ({ tag: 'u8' as const, val: b })),
  }
}

export function createFetchRegistration(): WasmcmRegistration {
  const handles = new Map<number, ResponseState>()
  let nextHandle = 1

  const router: WasmcmRouter = async (
    funcIdx: number,
    argsFrame: Uint8Array,
  ): Promise<Uint8Array> => {
    const args = decodeFrame(argsFrame)
    try {
      switch (funcIdx) {
        case 0: {  // send-request(method, url, headers, body) -> result<response-handle, error-code>
          const method = extractString(args[0])
          const url = extractString(args[1])
          const headers = extractHeaderMap(args[2])
          const body = extractBytes(args[3])
          const controller = new AbortController()
          let response: Response
          try {
            // TS 5.9+ demands fetch body be BodyInit with
            // ArrayBuffer-not-ArrayBufferLike; wrap via Blob.
            const requestBody = method === 'GET' || method === 'HEAD'
              ? undefined
              : new Blob([new Uint8Array(body).buffer as ArrayBuffer])
            response = await fetch(url, {
              method,
              headers,
              body: requestBody,
              signal: controller.signal,
            })
          } catch (e) {
            const err = e as Error
            throw new FetchError('network-error', `${err.name}: ${err.message}`)
          }
          const bodyStream = response.body
          if (!bodyStream) {
            throw new FetchError('network-error', 'response has no body stream')
          }
          const info = {
            status: response.status,
            headers: Array.from(response.headers.entries()),
          }
          const h = nextHandle++
          handles.set(h, {
            reader: bodyStream.getReader(),
            controller,
            info,
            closed: false,
          })
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: { tag: 'own', handle: h },
            },
          ])
        }
        case 1: {  // response-info(handle) -> result<response-head, error-code>
          const h = extractHandle(args[0])
          const state = handles.get(h)
          if (!state) throw new FetchError('bad-handle', `response-info: unknown handle ${h}`)
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: {
                tag: 'record',
                fields: [
                  { name: 'status', value: { tag: 'u16', val: state.info.status } },
                  {
                    name: 'headers',
                    value: {
                      tag: 'list',
                      items: state.info.headers.map(([k, v]) => ({
                        tag: 'tuple',
                        items: [
                          { tag: 'string', val: k },
                          { tag: 'string', val: v },
                        ],
                      })),
                    },
                  },
                ],
              },
            },
          ])
        }
        case 2: {  // read-response-chunk(handle, max: u64) -> result<list<u8>, error-code>
          const h = extractHandle(args[0])
          const max = Number(extractU64(args[1]))
          const state = handles.get(h)
          if (!state) throw new FetchError('bad-handle', `read-response-chunk: unknown handle ${h}`)
          if (state.closed) {
            return encodeFrame([
              {
                tag: 'result',
                ok: true,
                payload: bytesToListU8(new Uint8Array()),
              },
            ])
          }
          const { done, value } = await state.reader.read()
          if (done) {
            state.closed = true
            return encodeFrame([
              {
                tag: 'result',
                ok: true,
                payload: bytesToListU8(new Uint8Array()),
              },
            ])
          }
          const chunk = value && value.byteLength > max ? value.slice(0, max) : (value ?? new Uint8Array())
          return encodeFrame([
            {
              tag: 'result',
              ok: true,
              payload: bytesToListU8(chunk),
            },
          ])
        }
        case 3: {  // cancel(handle)
          const h = extractHandle(args[0])
          const state = handles.get(h)
          if (state) {
            state.controller.abort()
            state.closed = true
          }
          return encodeFrame([])
        }
        case 4: {  // [resource-drop]response-handle (implicit)
          const h = extractHandle(args[0])
          const state = handles.get(h)
          if (state) {
            state.controller.abort()
            handles.delete(h)
          }
          return encodeFrame([])
        }
        default:
          throw new Error(`${INTERFACE_NAME}: funcIdx ${funcIdx} out of range`)
      }
    } catch (e) {
      if (e instanceof FetchError) {
        return encodeFrame([
          {
            tag: 'result',
            ok: false,
            payload: errorToVariant(e),
          },
        ])
      }
      throw e
    }
  }

  return {
    interfaceName: INTERFACE_NAME,
    numFuncs: 5,  // 4 declared + 1 implicit resource-drop
    makeRouter: () => router,
  }
}
