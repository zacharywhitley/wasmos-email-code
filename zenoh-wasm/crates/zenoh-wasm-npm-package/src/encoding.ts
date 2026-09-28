// SPDX-License-Identifier: EPL-2.0 OR Apache-2.0
//
// Milestone 63 — Well-known Encoding constants. Mirrors upstream
// `zenoh::bytes::Encoding` const set. Pure convenience — the WIT
// boundary uses strings, but consumers should prefer the labeled
// constants over magic strings for typo-safety.

/**
 * Well-known Encoding constants. Pass any of these as the `encoding`
 * option in `Session.putWithOptions(...)` / `Query.reply(...)` etc.
 * Additional application-specific encodings are supported by passing
 * an arbitrary string.
 *
 * @example
 * ```ts
 * import { Encoding } from '@tegmentum/zenoh-wasm';
 * await sess.putWithOptions('demo/config', jsonBytes, {
 *     encoding: Encoding.APPLICATION_JSON,
 * });
 * ```
 */
export const Encoding = Object.freeze({
    ZENOH_BYTES: 'zenoh/bytes',
    ZENOH_STRING: 'zenoh/string',
    ZENOH_SERIALIZED: 'zenoh/serialized',
    APPLICATION_OCTET_STREAM: 'application/octet-stream',
    TEXT_PLAIN: 'text/plain',
    APPLICATION_JSON: 'application/json',
    TEXT_JSON: 'text/json',
    APPLICATION_CDR: 'application/cdr',
    APPLICATION_CBOR: 'application/cbor',
    APPLICATION_YAML: 'application/yaml',
    TEXT_YAML: 'text/yaml',
    TEXT_JSON5: 'text/json5',
    APPLICATION_PYTHON_SERIALIZED_OBJECT: 'application/python-serialized-object',
    APPLICATION_PROTOBUF: 'application/protobuf',
    APPLICATION_JAVA_SERIALIZED_OBJECT: 'application/java-serialized-object',
    APPLICATION_OPENMETRICS_TEXT: 'application/openmetrics-text',
    IMAGE_PNG: 'image/png',
    IMAGE_JPEG: 'image/jpeg',
    IMAGE_GIF: 'image/gif',
    IMAGE_BMP: 'image/bmp',
    IMAGE_WEBP: 'image/webp',
    APPLICATION_XML: 'application/xml',
    APPLICATION_X_WWW_FORM_URLENCODED: 'application/x-www-form-urlencoded',
    TEXT_HTML: 'text/html',
    TEXT_XML: 'text/xml',
    TEXT_CSS: 'text/css',
    TEXT_JAVASCRIPT: 'text/javascript',
    TEXT_MARKDOWN: 'text/markdown',
    TEXT_CSV: 'text/csv',
    APPLICATION_SQL: 'application/sql',
    APPLICATION_COAP_PAYLOAD: 'application/coap-payload',
    APPLICATION_JSON_PATCH_JSON: 'application/json-patch+json',
    APPLICATION_JSON_SEQ: 'application/json-seq',
    APPLICATION_JSONPATH: 'application/jsonpath',
    APPLICATION_JWT: 'application/jwt',
    APPLICATION_MP4: 'application/mp4',
    APPLICATION_SOAP_XML: 'application/soap+xml',
    APPLICATION_YANG: 'application/yang',
    AUDIO_AAC: 'audio/aac',
    AUDIO_FLAC: 'audio/flac',
    AUDIO_MP4: 'audio/mp4',
    AUDIO_OGG: 'audio/ogg',
    AUDIO_VORBIS: 'audio/vorbis',
    VIDEO_H261: 'video/h261',
    VIDEO_H263: 'video/h263',
    VIDEO_H264: 'video/h264',
    VIDEO_H265: 'video/h265',
    VIDEO_H266: 'video/h266',
    VIDEO_MP4: 'video/mp4',
    VIDEO_OGG: 'video/ogg',
    VIDEO_RAW: 'video/raw',
    VIDEO_VP8: 'video/vp8',
    VIDEO_VP9: 'video/vp9',
} as const);

export type EncodingName = typeof Encoding[keyof typeof Encoding];
