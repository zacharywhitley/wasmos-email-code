// The canonical girder message (wit/actor.wit girder:actor/types `message`) as
// jco lowers it. Shared by the host plugin (recv returns one) and the runtime.
export interface Message {
  source: { name: string; incarnation: { hi: bigint; lo: bigint } }
  destination: string
  correlation?: bigint
  messageType: string
  payload: Uint8Array
  metadata: Array<[string, string]>
  timestamp: bigint
  lane: 'request' | 'reply'
}
