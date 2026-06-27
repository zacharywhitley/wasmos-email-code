import { environment, exit as exit$1, stderr, stdin, stdout, terminalInput, terminalOutput, terminalStderr, terminalStdin, terminalStdout } from '@bytecodealliance/preview2-shim/cli';
import { monotonicClock, wallClock } from '@bytecodealliance/preview2-shim/clocks';
import { preopens, types } from '@bytecodealliance/preview2-shim/filesystem';
import { error, poll, streams } from '@bytecodealliance/preview2-shim/io';
import { aggregateFinalize, aggregateStep, authorize, collationCompare, onCommit, onRollback, onUpdate, scalarCall } from 'sqlite:wasm/dispatch';
import { listCacheUris, listResolvers, loadExtension, loadExtensionFromUri, purgeCache, registerResolver, registerWasmProvider, runFijiFunction, unloadExtension, unregisterResolver } from 'sqlite:wasm/extension-loader';
const { getArguments,
  getEnvironment } = environment;
const { exit } = exit$1;
const { getStderr } = stderr;
const { getStdin } = stdin;
const { getStdout } = stdout;
const { TerminalInput } = terminalInput;
const { TerminalOutput } = terminalOutput;
const { getTerminalStderr } = terminalStderr;
const { getTerminalStdin } = terminalStdin;
const { getTerminalStdout } = terminalStdout;
const { subscribeDuration,
  subscribeInstant } = monotonicClock;
const { now } = wallClock;
const { getDirectories } = preopens;
const { Descriptor } = types;
const { Error: Error$1 } = error;
const { Pollable } = poll;
const { InputStream,
  OutputStream } = streams;

let dv = new DataView(new ArrayBuffer());
const dataView = mem => dv.buffer === mem.buffer ? dv : dv = new DataView(mem.buffer);

const toInt64 = val => BigInt.asIntN(64, BigInt(val));

const toUint64 = val => BigInt.asUintN(64, BigInt(val));

function toInt32(val) {
  return val >> 0;
}

function toUint32(val) {
  return val >>> 0;
}

const utf8Decoder = new TextDecoder();

const utf8Encoder = new TextEncoder();
let utf8EncodedLen = 0;
function utf8Encode(s, realloc, memory) {
  if (typeof s !== 'string') throw new TypeError('expected a string');
  if (s.length === 0) {
    utf8EncodedLen = 0;
    return 1;
  }
  let buf = utf8Encoder.encode(s);
  let ptr = realloc(0, 0, 1, buf.length);
  new Uint8Array(memory.buffer).set(buf, ptr);
  utf8EncodedLen = buf.length;
  return ptr;
}

const T_FLAG = 1 << 30;

function rscTableCreateOwn (table, rep) {
  const free = table[0] & ~T_FLAG;
  if (free === 0) {
    table.push(0);
    table.push(rep | T_FLAG);
    return (table.length >> 1) - 1;
  }
  table[0] = table[free << 1];
  table[free << 1] = 0;
  table[(free << 1) + 1] = rep | T_FLAG;
  return free;
}

function rscTableRemove (table, handle) {
  const scope = table[handle << 1];
  const val = table[(handle << 1) + 1];
  const own = (val & T_FLAG) !== 0;
  const rep = val & ~T_FLAG;
  if (val === 0 || (scope & T_FLAG) !== 0) throw new TypeError('Invalid handle');
  table[handle << 1] = table[0] | T_FLAG;
  table[0] = handle | T_FLAG;
  return { rep, scope, own };
}

let curResourceBorrows = [];

let NEXT_TASK_ID = 0n;
function startCurrentTask(componentIdx, isAsync, entryFnName) {
  _debugLog('[startCurrentTask()] args', { componentIdx, isAsync });
  if (componentIdx === undefined || componentIdx === null) {
    throw new Error('missing/invalid component instance index while starting task');
  }
  const tasks = ASYNC_TASKS_BY_COMPONENT_IDX.get(componentIdx);
  
  const nextId = ++NEXT_TASK_ID;
  const newTask = new AsyncTask({ id: nextId, componentIdx, isAsync, entryFnName });
  const newTaskMeta = { id: nextId, componentIdx, task: newTask };
  
  ASYNC_CURRENT_TASK_IDS.push(nextId);
  ASYNC_CURRENT_COMPONENT_IDXS.push(componentIdx);
  
  if (!tasks) {
    ASYNC_TASKS_BY_COMPONENT_IDX.set(componentIdx, [newTaskMeta]);
    return nextId;
  } else {
    tasks.push(newTaskMeta);
  }
  
  return nextId;
}

function endCurrentTask(componentIdx, taskId) {
  _debugLog('[endCurrentTask()] args', { componentIdx });
  componentIdx ??= ASYNC_CURRENT_COMPONENT_IDXS.at(-1);
  taskId ??= ASYNC_CURRENT_TASK_IDS.at(-1);
  if (componentIdx === undefined || componentIdx === null) {
    throw new Error('missing/invalid component instance index while ending current task');
  }
  const tasks = ASYNC_TASKS_BY_COMPONENT_IDX.get(componentIdx);
  if (!tasks || !Array.isArray(tasks)) {
    throw new Error('missing/invalid tasks for component instance while ending task');
  }
  if (tasks.length == 0) {
    throw new Error('no current task(s) for component instance while ending task');
  }
  
  if (taskId) {
    const last = tasks[tasks.length - 1];
    if (last.id !== taskId) {
      throw new Error('current task does not match expected task ID');
    }
  }
  
  ASYNC_CURRENT_TASK_IDS.pop();
  ASYNC_CURRENT_COMPONENT_IDXS.pop();
  
  return tasks.pop();
}
const ASYNC_TASKS_BY_COMPONENT_IDX = new Map();
const ASYNC_CURRENT_TASK_IDS = [];
const ASYNC_CURRENT_COMPONENT_IDXS = [];

class AsyncTask {
  static State = {
    INITIAL: 'initial',
    CANCELLED: 'cancelled',
    CANCEL_PENDING: 'cancel-pending',
    CANCEL_DELIVERED: 'cancel-delivered',
    RESOLVED: 'resolved',
  }
  
  static BlockResult = {
    CANCELLED: 'block.cancelled',
    NOT_CANCELLED: 'block.not-cancelled',
  }
  
  #id;
  #componentIdx;
  #state;
  #isAsync;
  #onResolve = null;
  #entryFnName = null;
  #subtasks = [];
  #completionPromise = null;
  
  cancelled = false;
  requested = false;
  alwaysTaskReturn = false;
  
  returnCalls =  0;
  storage = [0, 0];
  borrowedHandles = {};
  
  awaitableResume = null;
  awaitableCancel = null;
  
  
  constructor(opts) {
    if (opts?.id === undefined) { throw new TypeError('missing task ID during task creation'); }
    this.#id = opts.id;
    if (opts?.componentIdx === undefined) {
      throw new TypeError('missing component id during task creation');
    }
    this.#componentIdx = opts.componentIdx;
    this.#state = AsyncTask.State.INITIAL;
    this.#isAsync = opts?.isAsync ?? false;
    this.#entryFnName = opts.entryFnName;
    
    const {
      promise: completionPromise,
      resolve: resolveCompletionPromise,
      reject: rejectCompletionPromise,
    } = Promise.withResolvers();
    this.#completionPromise = completionPromise;
    
    this.#onResolve = (results) => {
      // TODO: handle external facing cancellation (should likely be a rejection)
      resolveCompletionPromise(results);
    }
  }
  
  taskState() { return this.#state.slice(); }
  id() { return this.#id; }
  componentIdx() { return this.#componentIdx; }
  isAsync() { return this.#isAsync; }
  entryFnName() { return this.#entryFnName; }
  completionPromise() { return this.#completionPromise; }
  
  mayEnter(task) {
    const cstate = getOrCreateAsyncState(this.#componentIdx);
    if (!cstate.backpressure) {
      _debugLog('[AsyncTask#mayEnter()] disallowed due to backpressure', { taskID: this.#id });
      return false;
    }
    if (!cstate.callingSyncImport()) {
      _debugLog('[AsyncTask#mayEnter()] disallowed due to sync import call', { taskID: this.#id });
      return false;
    }
    const callingSyncExportWithSyncPending = cstate.callingSyncExport && !task.isAsync;
    if (!callingSyncExportWithSyncPending) {
      _debugLog('[AsyncTask#mayEnter()] disallowed due to sync export w/ sync pending', { taskID: this.#id });
      return false;
    }
    return true;
  }
  
  async enter() {
    _debugLog('[AsyncTask#enter()] args', { taskID: this.#id });
    
    // TODO: assert scheduler locked
    // TODO: trap if on the stack
    
    const cstate = getOrCreateAsyncState(this.#componentIdx);
    
    let mayNotEnter = !this.mayEnter(this);
    const componentHasPendingTasks = cstate.pendingTasks > 0;
    if (mayNotEnter || componentHasPendingTasks) {
      throw new Error('in enter()'); // TODO: remove
      cstate.pendingTasks.set(this.#id, new Awaitable(new Promise()));
      
      const blockResult = await this.onBlock(awaitable);
      if (blockResult) {
        // TODO: find this pending task in the component
        const pendingTask = cstate.pendingTasks.get(this.#id);
        if (!pendingTask) {
          throw new Error('pending task [' + this.#id + '] not found for component instance');
        }
        cstate.pendingTasks.remove(this.#id);
        this.#onResolve(new Error('failed enter'));
        return false;
      }
      
      mayNotEnter = !this.mayEnter(this);
      if (!mayNotEnter || !cstate.startPendingTask) {
        throw new Error('invalid component entrance/pending task resolution');
      }
      cstate.startPendingTask = false;
    }
    
    if (!this.isAsync) { cstate.callingSyncExport = true; }
    
    return true;
  }
  
  async waitForEvent(opts) {
    const { waitableSetRep, isAsync } = opts;
    _debugLog('[AsyncTask#waitForEvent()] args', { taskID: this.#id, waitableSetRep, isAsync });
    
    if (this.#isAsync !== isAsync) {
      throw new Error('async waitForEvent called on non-async task');
    }
    
    if (this.status === AsyncTask.State.CANCEL_PENDING) {
      this.#state = AsyncTask.State.CANCEL_DELIVERED;
      return {
        code: ASYNC_EVENT_CODE.TASK_CANCELLED,
      };
    }
    
    const state = getOrCreateAsyncState(this.#componentIdx);
    const waitableSet = state.waitableSets.get(waitableSetRep);
    if (!waitableSet) { throw new Error('missing/invalid waitable set'); }
    
    waitableSet.numWaiting += 1;
    let event = null;
    
    while (event == null) {
      const awaitable = new Awaitable(waitableSet.getPendingEvent());
      const waited = await this.blockOn({ awaitable, isAsync, isCancellable: true });
      if (waited) {
        if (this.#state !== AsyncTask.State.INITIAL) {
          throw new Error('task should be in initial state found [' + this.#state + ']');
        }
        this.#state = AsyncTask.State.CANCELLED;
        return {
          code: ASYNC_EVENT_CODE.TASK_CANCELLED,
        };
      }
      
      event = waitableSet.poll();
    }
    
    waitableSet.numWaiting -= 1;
    return event;
  }
  
  waitForEventSync(opts) {
    throw new Error('AsyncTask#yieldSync() not implemented')
  }
  
  async pollForEvent(opts) {
    const { waitableSetRep, isAsync } = opts;
    _debugLog('[AsyncTask#pollForEvent()] args', { taskID: this.#id, waitableSetRep, isAsync });
    
    if (this.#isAsync !== isAsync) {
      throw new Error('async pollForEvent called on non-async task');
    }
    
    throw new Error('AsyncTask#pollForEvent() not implemented');
  }
  
  pollForEventSync(opts) {
    throw new Error('AsyncTask#yieldSync() not implemented')
  }
  
  async blockOn(opts) {
    const { awaitable, isCancellable, forCallback } = opts;
    _debugLog('[AsyncTask#blockOn()] args', { taskID: this.#id, awaitable, isCancellable, forCallback });
    
    if (awaitable.resolved() && !ASYNC_DETERMINISM && _coinFlip()) {
      return AsyncTask.BlockResult.NOT_CANCELLED;
    }
    
    const cstate = getOrCreateAsyncState(this.#componentIdx);
    if (forCallback) { cstate.exclusiveRelease(); }
    
    let cancelled = await this.onBlock(awaitable);
    if (cancelled === AsyncTask.BlockResult.CANCELLED && !isCancellable) {
      const secondCancel = await this.onBlock(awaitable);
      if (secondCancel !== AsyncTask.BlockResult.NOT_CANCELLED) {
        throw new Error('uncancellable task was canceled despite second onBlock()');
      }
    }
    
    if (forCallback) {
      const acquired = new Awaitable(cstate.exclusiveLock());
      cancelled = await this.onBlock(acquired);
      if (cancelled === AsyncTask.BlockResult.CANCELLED) {
        const secondCancel = await this.onBlock(acquired);
        if (secondCancel !== AsyncTask.BlockResult.NOT_CANCELLED) {
          throw new Error('uncancellable callback task was canceled despite second onBlock()');
        }
      }
    }
    
    if (cancelled === AsyncTask.BlockResult.CANCELLED) {
      if (this.#state !== AsyncTask.State.INITIAL) {
        throw new Error('cancelled task is not at initial state');
      }
      if (isCancellable) {
        this.#state = AsyncTask.State.CANCELLED;
        return AsyncTask.BlockResult.CANCELLED;
      } else {
        this.#state = AsyncTask.State.CANCEL_PENDING;
        return AsyncTask.BlockResult.NOT_CANCELLED;
      }
    }
    
    return AsyncTask.BlockResult.NOT_CANCELLED;
  }
  
  async onBlock(awaitable) {
    _debugLog('[AsyncTask#onBlock()] args', { taskID: this.#id, awaitable });
    if (!(awaitable instanceof Awaitable)) {
      throw new Error('invalid awaitable during onBlock');
    }
    
    // Build a promise that this task can await on which resolves when it is awoken
    const { promise, resolve, reject } = Promise.withResolvers();
    this.awaitableResume = () => {
      _debugLog('[AsyncTask] resuming after onBlock', { taskID: this.#id });
      resolve();
    };
    this.awaitableCancel = (err) => {
      _debugLog('[AsyncTask] rejecting after onBlock', { taskID: this.#id, err });
      reject(err);
    };
    
    // Park this task/execution to be handled later
    const state = getOrCreateAsyncState(this.#componentIdx);
    state.parkTaskOnAwaitable({ awaitable, task: this });
    
    try {
      await promise;
      return AsyncTask.BlockResult.NOT_CANCELLED;
    } catch (err) {
      // rejection means task cancellation
      return AsyncTask.BlockResult.CANCELLED;
    }
  }
  
  async asyncOnBlock(awaitable) {
    _debugLog('[AsyncTask#asyncOnBlock()] args', { taskID: this.#id, awaitable });
    if (!(awaitable instanceof Awaitable)) {
      throw new Error('invalid awaitable during onBlock');
    }
    // TODO: watch for waitable AND cancellation
    // TODO: if it WAS cancelled:
    // - return true
    // - only once per subtask
    // - do not wait on the scheduler
    // - control flow should go to the subtask (only once)
    // - Once subtask blocks/resolves, reqlinquishControl() will tehn resolve request_cancel_end (without scheduler lock release)
    // - control flow goes back to request_cancel
    //
    // Subtask cancellation should work similarly to an async import call -- runs sync up until
    // the subtask blocks or resolves
    //
    throw new Error('AsyncTask#asyncOnBlock() not yet implemented');
  }
  
  async yield(opts) {
    const { isCancellable, forCallback } = opts;
    _debugLog('[AsyncTask#yield()] args', { taskID: this.#id, isCancellable, forCallback });
    
    if (isCancellable && this.status === AsyncTask.State.CANCEL_PENDING) {
      this.#state = AsyncTask.State.CANCELLED;
      return {
        code: ASYNC_EVENT_CODE.TASK_CANCELLED,
        payload: [0, 0],
      };
    }
    
    // TODO: Awaitables need to *always* trigger the parking mechanism when they're done...?
    // TODO: Component async state should remember which awaitables are done and work to clear tasks waiting
    
    const blockResult = await this.blockOn({
      awaitable: new Awaitable(new Promise(resolve => setTimeout(resolve, 0))),
      isCancellable,
      forCallback,
    });
    
    if (blockResult === AsyncTask.BlockResult.CANCELLED) {
      if (this.#state !== AsyncTask.State.INITIAL) {
        throw new Error('task should be in initial state found [' + this.#state + ']');
      }
      this.#state = AsyncTask.State.CANCELLED;
      return {
        code: ASYNC_EVENT_CODE.TASK_CANCELLED,
        payload: [0, 0],
      };
    }
    
    return {
      code: ASYNC_EVENT_CODE.NONE,
      payload: [0, 0],
    };
  }
  
  yieldSync(opts) {
    throw new Error('AsyncTask#yieldSync() not implemented')
  }
  
  cancel() {
    _debugLog('[AsyncTask#cancel()] args', { });
    if (!this.taskState() !== AsyncTask.State.CANCEL_DELIVERED) {
      throw new Error('invalid task state for cancellation');
    }
    if (this.borrowedHandles.length > 0) { throw new Error('task still has borrow handles'); }
    
    this.#onResolve(new Error('cancelled'));
    this.#state = AsyncTask.State.RESOLVED;
  }
  
  resolve(results) {
    _debugLog('[AsyncTask#resolve()] args', { results });
    if (this.#state === AsyncTask.State.RESOLVED) {
      throw new Error('task is already resolved');
    }
    if (this.borrowedHandles.length > 0) { throw new Error('task still has borrow handles'); }
    this.#onResolve(results.length === 1 ? results[0] : results);
    this.#state = AsyncTask.State.RESOLVED;
  }
  
  exit() {
    _debugLog('[AsyncTask#exit()] args', { });
    
    // TODO: ensure there is only one task at a time (scheduler.lock() functionality)
    if (this.#state !== AsyncTask.State.RESOLVED) {
      throw new Error('task exited without resolution');
    }
    if (this.borrowedHandles > 0) {
      throw new Error('task exited without clearing borrowed handles');
    }
    
    const state = getOrCreateAsyncState(this.#componentIdx);
    if (!state) { throw new Error('missing async state for component [' + this.#componentIdx + ']'); }
    if (!this.#isAsync && !state.inSyncExportCall) {
      throw new Error('sync task must be run from components known to be in a sync export call');
    }
    state.inSyncExportCall = false;
    
    this.startPendingTask();
  }
  
  startPendingTask(args) {
    _debugLog('[AsyncTask#startPendingTask()] args', args);
    throw new Error('AsyncTask#startPendingTask() not implemented');
  }
  
  createSubtask(args) {
    _debugLog('[AsyncTask#createSubtask()] args', args);
    const newSubtask = new AsyncSubtask({
      componentIdx: this.componentIdx(),
      taskID: this.id(),
      memoryIdx: args?.memoryIdx,
    });
    this.#subtasks.push(newSubtask);
    return newSubtask;
  }
  
  currentSubtask() {
    _debugLog('[AsyncTask#currentSubtask()]');
    if (this.#subtasks.length === 0) { throw new Error('no current subtask'); }
    return this.#subtasks.at(-1);
  }
  
  endCurrentSubtask() {
    _debugLog('[AsyncTask#endCurrentSubtask()]');
    if (this.#subtasks.length === 0) { throw new Error('cannot end current subtask: no current subtask'); }
    const subtask = this.#subtasks.pop();
    subtask.drop();
    return subtask;
  }
}

function unpackCallbackResult(result) {
  _debugLog('[unpackCallbackResult()] args', { result });
  if (!(_typeCheckValidI32(result))) { throw new Error('invalid callback return value [' + result + '], not a valid i32'); }
  const eventCode = result & 0xF;
  if (eventCode < 0 || eventCode > 3) {
    throw new Error('invalid async return value [' + eventCode + '], outside callback code range');
  }
  if (result < 0 || result >= 2**32) { throw new Error('invalid callback result'); }
  // TODO: table max length check?
  const waitableSetIdx = result >> 4;
  return [eventCode, waitableSetIdx];
}
const ASYNC_STATE = new Map();

function getOrCreateAsyncState(componentIdx, init) {
  if (!ASYNC_STATE.has(componentIdx)) {
    ASYNC_STATE.set(componentIdx, new ComponentAsyncState());
  }
  return ASYNC_STATE.get(componentIdx);
}

class ComponentAsyncState {
  #callingAsyncImport = false;
  #syncImportWait = Promise.withResolvers();
  #lock = null;
  
  mayLeave = true;
  waitableSets = new RepTable();
  waitables = new RepTable();
  
  #parkedTasks = new Map();
  
  callingSyncImport(val) {
    if (val === undefined) { return this.#callingAsyncImport; }
    if (typeof val !== 'boolean') { throw new TypeError('invalid setting for async import'); }
    const prev = this.#callingAsyncImport;
    this.#callingAsyncImport = val;
    if (prev === true && this.#callingAsyncImport === false) {
      this.#notifySyncImportEnd();
    }
  }
  
  #notifySyncImportEnd() {
    const existing = this.#syncImportWait;
    this.#syncImportWait = Promise.withResolvers();
    existing.resolve();
  }
  
  async waitForSyncImportCallEnd() {
    await this.#syncImportWait.promise;
  }
  
  parkTaskOnAwaitable(args) {
    if (!args.awaitable) { throw new TypeError('missing awaitable when trying to park'); }
    if (!args.task) { throw new TypeError('missing task when trying to park'); }
    const { awaitable, task } = args;
    
    let taskList = this.#parkedTasks.get(awaitable.id());
    if (!taskList) {
      taskList = [];
      this.#parkedTasks.set(awaitable.id(), taskList);
    }
    taskList.push(task);
    
    this.wakeNextTaskForAwaitable(awaitable);
  }
  
  wakeNextTaskForAwaitable(awaitable) {
    if (!awaitable) { throw new TypeError('missing awaitable when waking next task'); }
    const awaitableID = awaitable.id();
    
    const taskList = this.#parkedTasks.get(awaitableID);
    if (!taskList || taskList.length === 0) {
      _debugLog('[ComponentAsyncState] no tasks waiting for awaitable', { awaitableID: awaitable.id() });
      return;
    }
    
    let task = taskList.shift(); // todo(perf)
    if (!task) { throw new Error('no task in parked list despite previous check'); }
    
    if (!task.awaitableResume) {
      throw new Error('task ready due to awaitable is missing resume', { taskID: task.id(), awaitableID });
    }
    task.awaitableResume();
  }
  
  async exclusiveLock() {  // TODO: use atomics
  if (this.#lock === null) {
    this.#lock = { ticket: 0n };
  }
  
  // Take a ticket for the next valid usage
  const ticket = ++this.#lock.ticket;
  
  _debugLog('[ComponentAsyncState#exclusiveLock()] locking', {
    currentTicket: ticket - 1n,
    ticket
  });
  
  // If there is an active promise, then wait for it
  let finishedTicket;
  while (this.#lock.promise) {
    finishedTicket = await this.#lock.promise;
    if (finishedTicket === ticket - 1n) { break; }
  }
  
  const { promise, resolve } = Promise.withResolvers();
  this.#lock = {
    ticket,
    promise,
    resolve,
  };
  
  return this.#lock.promise;
}

exclusiveRelease() {
  _debugLog('[ComponentAsyncState#exclusiveRelease()] releasing', {
    currentTicket: this.#lock === null ? 'none' : this.#lock.ticket,
  });
  
  if (this.#lock === null) { return; }
  
  const existingLock = this.#lock;
  this.#lock = null;
  existingLock.resolve(existingLock.ticket);
}

isExclusivelyLocked() { return this.#lock !== null; }

}

function prepareCall(memoryIdx) {
  _debugLog('[prepareCall()] args', { memoryIdx });
  
  const taskMeta = getCurrentTask(ASYNC_CURRENT_COMPONENT_IDXS.at(-1), ASYNC_CURRENT_TASK_IDS.at(-1));
  if (!taskMeta) { throw new Error('invalid/missing current async task meta during prepare call'); }
  
  const task = taskMeta.task;
  if (!task) { throw new Error('unexpectedly missing task in task meta during prepare call'); }
  
  const state = getOrCreateAsyncState(task.componentIdx());
  if (!state) {
    throw new Error('invalid/missing async state for component instance [' + componentInstanceID + ']');
  }
  
  const subtask = task.createSubtask({
    memoryIdx,
  });
  
}

function asyncStartCall(callbackIdx, postReturnIdx) {
  _debugLog('[asyncStartCall()] args', { callbackIdx, postReturnIdx });
  
  const taskMeta = getCurrentTask(ASYNC_CURRENT_COMPONENT_IDXS.at(-1), ASYNC_CURRENT_TASK_IDS.at(-1));
  if (!taskMeta) { throw new Error('invalid/missing current async task meta during prepare call'); }
  
  const task = taskMeta.task;
  if (!task) { throw new Error('unexpectedly missing task in task meta during prepare call'); }
  
  const subtask = task.currentSubtask();
  if (!subtask) { throw new Error('invalid/missing subtask during async start call'); }
  
  return Number(subtask.waitableRep()) << 4 | subtask.getStateNumber();
}

function syncStartCall(callbackIdx) {
  _debugLog('[syncStartCall()] args', { callbackIdx });
}

if (!Promise.withResolvers) {
  Promise.withResolvers = () => {
    let resolve;
    let reject;
    const promise = new Promise((res, rej) => {
      resolve = res;
      reject = rej;
    });
    return { promise, resolve, reject };
  };
}

const _debugLog = (...args) => {
  if (!globalThis?.process?.env?.JCO_DEBUG) { return; }
  console.debug(...args);
}
const ASYNC_DETERMINISM = 'random';
const _coinFlip = () => { return Math.random() > 0.5; };
const I32_MAX = 2_147_483_647;
const I32_MIN = -2_147_483_648;
const _typeCheckValidI32 = (n) => typeof n === 'number' && n >= I32_MIN && n <= I32_MAX;

const base64Compile = str => WebAssembly.compile(typeof Buffer !== 'undefined' ? Buffer.from(str, 'base64') : Uint8Array.from(atob(str), b => b.charCodeAt(0)));

const isNode = typeof process !== 'undefined' && process.versions && process.versions.node;
let _fs;
async function fetchCompile (url) {
  if (isNode) {
    _fs = _fs || await import('node:fs/promises');
    return WebAssembly.compile(await _fs.readFile(url));
  }
  return fetch(url).then(WebAssembly.compileStreaming);
}

const symbolCabiDispose = Symbol.for('cabiDispose');

const symbolRscHandle = Symbol('handle');

const symbolRscRep = Symbol.for('cabiRep');

const symbolDispose = Symbol.dispose || Symbol.for('dispose');

const handleTables = [];

class ComponentError extends Error {
  constructor (value) {
    const enumerable = typeof value !== 'string';
    super(enumerable ? `${String(value)} (see error.payload)` : value);
    Object.defineProperty(this, 'payload', { value, enumerable });
  }
}

function getErrorPayload(e) {
  if (e && hasOwnProperty.call(e, 'payload')) return e.payload;
  if (e instanceof Error) throw e;
  return e;
}

class RepTable {
  #data = [0, null];
  
  insert(val) {
    _debugLog('[RepTable#insert()] args', { val });
    const freeIdx = this.#data[0];
    if (freeIdx === 0) {
      this.#data.push(val);
      this.#data.push(null);
      return (this.#data.length >> 1) - 1;
    }
    this.#data[0] = this.#data[freeIdx << 1];
    const placementIdx = freeIdx << 1;
    this.#data[placementIdx] = val;
    this.#data[placementIdx + 1] = null;
    return freeIdx;
  }
  
  get(rep) {
    _debugLog('[RepTable#get()] args', { rep });
    const baseIdx = rep << 1;
    const val = this.#data[baseIdx];
    return val;
  }
  
  contains(rep) {
    _debugLog('[RepTable#contains()] args', { rep });
    const baseIdx = rep << 1;
    return !!this.#data[baseIdx];
  }
  
  remove(rep) {
    _debugLog('[RepTable#remove()] args', { rep });
    if (this.#data.length === 2) { throw new Error('invalid'); }
    
    const baseIdx = rep << 1;
    const val = this.#data[baseIdx];
    if (val === 0) { throw new Error('invalid resource rep (cannot be 0)'); }
    
    this.#data[baseIdx] = this.#data[0];
    this.#data[0] = rep;
    
    return val;
  }
  
  clear() {
    _debugLog('[RepTable#clear()] args', { rep });
    this.#data = [0, null];
  }
}

const hasOwnProperty = Object.prototype.hasOwnProperty;

const instantiateCore = WebAssembly.instantiate;


let exports0;

function trampoline0() {
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="purge-cache"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'purge-cache');
  const ret = purgeCache();
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="purge-cache"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="purge-cache"][Instruction::Return]', {
    funcName: 'purge-cache',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return toUint64(ret);
}


function trampoline8(arg0) {
  let variant0;
  switch (arg0) {
    case 0: {
      variant0= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      variant0= {
        tag: 'err',
        val: undefined
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="wasi:cli/exit@0.2.6", function="exit"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'exit');
  exit(variant0);
  _debugLog('[iface="wasi:cli/exit@0.2.6", function="exit"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="wasi:cli/exit@0.2.6", function="exit"][Instruction::Return]', {
    funcName: 'exit',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable1 = [T_FLAG, 0];
const captureTable1= new Map();
let captureCnt1 = 0;
handleTables[1] = handleTable1;

function trampoline9(arg0) {
  var handle1 = arg0;
  var rep2 = handleTable1[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable1.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Pollable.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/poll@0.2.6", function="[method]pollable.block"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]pollable.block');
  rsc0.block();
  _debugLog('[iface="wasi:io/poll@0.2.6", function="[method]pollable.block"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  _debugLog('[iface="wasi:io/poll@0.2.6", function="[method]pollable.block"][Instruction::Return]', {
    funcName: '[method]pollable.block',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable2 = [T_FLAG, 0];
const captureTable2= new Map();
let captureCnt2 = 0;
handleTables[2] = handleTable2;

function trampoline10(arg0) {
  var handle1 = arg0;
  var rep2 = handleTable2[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable2.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(InputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.subscribe"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]input-stream.subscribe');
  const ret = rsc0.subscribe();
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.subscribe"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle3 = ret[symbolRscHandle];
  if (!handle3) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle3 = rscTableCreateOwn(handleTable1, rep);
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.subscribe"][Instruction::Return]', {
    funcName: '[method]input-stream.subscribe',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle3;
}

const handleTable3 = [T_FLAG, 0];
const captureTable3= new Map();
let captureCnt3 = 0;
handleTables[3] = handleTable3;

function trampoline11(arg0) {
  var handle1 = arg0;
  var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.subscribe');
  const ret = rsc0.subscribe();
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle3 = ret[symbolRscHandle];
  if (!handle3) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle3 = rscTableCreateOwn(handleTable1, rep);
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.subscribe"][Instruction::Return]', {
    funcName: '[method]output-stream.subscribe',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle3;
}


function trampoline12() {
  _debugLog('[iface="wasi:cli/stdin@0.2.6", function="get-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stdin');
  const ret = getStdin();
  _debugLog('[iface="wasi:cli/stdin@0.2.6", function="get-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  if (!(ret instanceof InputStream)) {
    throw new TypeError('Resource error: Not a valid "InputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt2;
    captureTable2.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable2, rep);
  }
  _debugLog('[iface="wasi:cli/stdin@0.2.6", function="get-stdin"][Instruction::Return]', {
    funcName: 'get-stdin',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline13() {
  _debugLog('[iface="wasi:cli/stdout@0.2.6", function="get-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stdout');
  const ret = getStdout();
  _debugLog('[iface="wasi:cli/stdout@0.2.6", function="get-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable3, rep);
  }
  _debugLog('[iface="wasi:cli/stdout@0.2.6", function="get-stdout"][Instruction::Return]', {
    funcName: 'get-stdout',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline14() {
  _debugLog('[iface="wasi:cli/stderr@0.2.6", function="get-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stderr');
  const ret = getStderr();
  _debugLog('[iface="wasi:cli/stderr@0.2.6", function="get-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable3, rep);
  }
  _debugLog('[iface="wasi:cli/stderr@0.2.6", function="get-stderr"][Instruction::Return]', {
    funcName: 'get-stderr',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline15(arg0) {
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-instant"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'subscribe-instant');
  const ret = subscribeInstant(BigInt.asUintN(64, arg0));
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-instant"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable1, rep);
  }
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-instant"][Instruction::Return]', {
    funcName: 'subscribe-instant',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline16(arg0) {
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-duration"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'subscribe-duration');
  const ret = subscribeDuration(BigInt.asUintN(64, arg0));
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-duration"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable1, rep);
  }
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.6", function="subscribe-duration"][Instruction::Return]', {
    funcName: 'subscribe-duration',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}

let exports1;
let memory0;
let realloc0;

function trampoline17(arg0, arg1, arg2, arg3, arg4) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-finalize"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'aggregate-finalize');
  let ret;
  try {
    ret = { tag: 'ok', val: aggregateFinalize(result0, BigInt.asUintN(64, arg2), BigInt.asUintN(64, arg3))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-finalize"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg4 + 0, 0, true);
      var variant3 = e;
      switch (variant3.tag) {
        case 'null': {
          dataView(memory0).setInt8(arg4 + 8, 0, true);
          break;
        }
        case 'integer': {
          const e = variant3.val;
          dataView(memory0).setInt8(arg4 + 8, 1, true);
          dataView(memory0).setBigInt64(arg4 + 16, toInt64(e), true);
          break;
        }
        case 'real': {
          const e = variant3.val;
          dataView(memory0).setInt8(arg4 + 8, 2, true);
          dataView(memory0).setFloat64(arg4 + 16, +e, true);
          break;
        }
        case 'text': {
          const e = variant3.val;
          dataView(memory0).setInt8(arg4 + 8, 3, true);
          var ptr1 = utf8Encode(e, realloc0, memory0);
          var len1 = utf8EncodedLen;
          dataView(memory0).setUint32(arg4 + 20, len1, true);
          dataView(memory0).setUint32(arg4 + 16, ptr1, true);
          break;
        }
        case 'blob': {
          const e = variant3.val;
          dataView(memory0).setInt8(arg4 + 8, 4, true);
          var val2 = e;
          var len2 = val2.byteLength;
          var ptr2 = realloc0(0, 0, 1, len2 * 1);
          var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
          (new Uint8Array(memory0.buffer, ptr2, len2 * 1)).set(src2);
          dataView(memory0).setUint32(arg4 + 20, len2, true);
          dataView(memory0).setUint32(arg4 + 16, ptr2, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant3.tag)}\` (received \`${variant3}\`) specified for \`SqlValue\``);
        }
      }
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg4 + 0, 1, true);
      var ptr4 = utf8Encode(e, realloc0, memory0);
      var len4 = utf8EncodedLen;
      dataView(memory0).setUint32(arg4 + 12, len4, true);
      dataView(memory0).setUint32(arg4 + 8, ptr4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-finalize"][Instruction::Return]', {
    funcName: 'aggregate-finalize',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline18(arg0, arg1) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-commit"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'on-commit');
  const ret = onCommit(result0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-commit"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-commit"][Instruction::Return]', {
    funcName: 'on-commit',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return ret ? 1 : 0;
}


function trampoline19(arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  let enum1;
  switch (arg2) {
    case 0: {
      enum1 = 'insert';
      break;
    }
    case 1: {
      enum1 = 'update';
      break;
    }
    case 2: {
      enum1 = 'delete';
      break;
    }
    default: {
      throw new TypeError('invalid discriminant specified for UpdateOperation');
    }
  }
  var ptr2 = arg3;
  var len2 = arg4;
  var result2 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr2, len2));
  var ptr3 = arg5;
  var len3 = arg6;
  var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-update"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'on-update');
  onUpdate(result0, enum1, result2, result3, arg7);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-update"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-update"][Instruction::Return]', {
    funcName: 'on-update',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline20(arg0, arg1) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-rollback"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'on-rollback');
  onRollback(result0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-rollback"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="on-rollback"][Instruction::Return]', {
    funcName: 'on-rollback',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline21(arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11, arg12, arg13, arg14) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  let enum1;
  switch (arg2) {
    case 0: {
      enum1 = 'create-index';
      break;
    }
    case 1: {
      enum1 = 'create-table';
      break;
    }
    case 2: {
      enum1 = 'create-temp-index';
      break;
    }
    case 3: {
      enum1 = 'create-temp-table';
      break;
    }
    case 4: {
      enum1 = 'create-temp-trigger';
      break;
    }
    case 5: {
      enum1 = 'create-temp-view';
      break;
    }
    case 6: {
      enum1 = 'create-trigger';
      break;
    }
    case 7: {
      enum1 = 'create-view';
      break;
    }
    case 8: {
      enum1 = 'delete';
      break;
    }
    case 9: {
      enum1 = 'drop-index';
      break;
    }
    case 10: {
      enum1 = 'drop-table';
      break;
    }
    case 11: {
      enum1 = 'drop-temp-index';
      break;
    }
    case 12: {
      enum1 = 'drop-temp-table';
      break;
    }
    case 13: {
      enum1 = 'drop-temp-trigger';
      break;
    }
    case 14: {
      enum1 = 'drop-temp-view';
      break;
    }
    case 15: {
      enum1 = 'drop-trigger';
      break;
    }
    case 16: {
      enum1 = 'drop-view';
      break;
    }
    case 17: {
      enum1 = 'insert';
      break;
    }
    case 18: {
      enum1 = 'pragma';
      break;
    }
    case 19: {
      enum1 = 'read';
      break;
    }
    case 20: {
      enum1 = 'select';
      break;
    }
    case 21: {
      enum1 = 'transaction';
      break;
    }
    case 22: {
      enum1 = 'update';
      break;
    }
    case 23: {
      enum1 = 'attach';
      break;
    }
    case 24: {
      enum1 = 'detach';
      break;
    }
    case 25: {
      enum1 = 'alter-table';
      break;
    }
    case 26: {
      enum1 = 'reindex';
      break;
    }
    case 27: {
      enum1 = 'analyze';
      break;
    }
    case 28: {
      enum1 = 'create-vtable';
      break;
    }
    case 29: {
      enum1 = 'drop-vtable';
      break;
    }
    case 30: {
      enum1 = 'function';
      break;
    }
    case 31: {
      enum1 = 'savepoint';
      break;
    }
    case 32: {
      enum1 = 'recursive';
      break;
    }
    default: {
      throw new TypeError('invalid discriminant specified for AuthAction');
    }
  }
  let variant3;
  switch (arg3) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      var ptr2 = arg4;
      var len2 = arg5;
      var result2 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr2, len2));
      variant3 = result2;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant5;
  switch (arg6) {
    case 0: {
      variant5 = undefined;
      break;
    }
    case 1: {
      var ptr4 = arg7;
      var len4 = arg8;
      var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
      variant5 = result4;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant7;
  switch (arg9) {
    case 0: {
      variant7 = undefined;
      break;
    }
    case 1: {
      var ptr6 = arg10;
      var len6 = arg11;
      var result6 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr6, len6));
      variant7 = result6;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant9;
  switch (arg12) {
    case 0: {
      variant9 = undefined;
      break;
    }
    case 1: {
      var ptr8 = arg13;
      var len8 = arg14;
      var result8 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr8, len8));
      variant9 = result8;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="authorize"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'authorize');
  const ret = authorize(result0, enum1, variant3, variant5, variant7, variant9);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="authorize"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var val10 = ret;
  let enum10;
  switch (val10) {
    case 'ok': {
      enum10 = 0;
      break;
    }
    case 'deny': {
      enum10 = 1;
      break;
    }
    case 'ignore': {
      enum10 = 2;
      break;
    }
    default: {
      if ((ret) instanceof Error) {
        console.error(ret);
      }
      
      throw new TypeError(`"${val10}" is not one of the cases of auth-result`);
    }
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="authorize"][Instruction::Return]', {
    funcName: 'authorize',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return enum10;
}


function trampoline22(arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  var ptr1 = arg3;
  var len1 = arg4;
  var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
  var ptr2 = arg5;
  var len2 = arg6;
  var result2 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr2, len2));
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="collation-compare"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'collation-compare');
  const ret = collationCompare(result0, BigInt.asUintN(64, arg2), result1, result2);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="collation-compare"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="collation-compare"][Instruction::Return]', {
    funcName: 'collation-compare',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return toInt32(ret);
}


function trampoline23(arg0, arg1, arg2, arg3, arg4, arg5) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  var len4 = arg4;
  var base4 = arg3;
  var result4 = [];
  for (let i = 0; i < len4; i++) {
    const base = base4 + i * 16;
    let variant3;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant3= {
          tag: 'null',
        };
        break;
      }
      case 1: {
        variant3= {
          tag: 'integer',
          val: dataView(memory0).getBigInt64(base + 8, true)
        };
        break;
      }
      case 2: {
        variant3= {
          tag: 'real',
          val: dataView(memory0).getFloat64(base + 8, true)
        };
        break;
      }
      case 3: {
        var ptr1 = dataView(memory0).getUint32(base + 8, true);
        var len1 = dataView(memory0).getUint32(base + 12, true);
        var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
        variant3= {
          tag: 'text',
          val: result1
        };
        break;
      }
      case 4: {
        var ptr2 = dataView(memory0).getUint32(base + 8, true);
        var len2 = dataView(memory0).getUint32(base + 12, true);
        var result2 = new Uint8Array(memory0.buffer.slice(ptr2, ptr2 + len2 * 1));
        variant3= {
          tag: 'blob',
          val: result2
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for SqlValue');
      }
    }
    result4.push(variant3);
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="scalar-call"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'scalar-call');
  let ret;
  try {
    ret = { tag: 'ok', val: scalarCall(result0, BigInt.asUintN(64, arg2), result4)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="scalar-call"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant9 = ret;
  switch (variant9.tag) {
    case 'ok': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg5 + 0, 0, true);
      var variant7 = e;
      switch (variant7.tag) {
        case 'null': {
          dataView(memory0).setInt8(arg5 + 8, 0, true);
          break;
        }
        case 'integer': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg5 + 8, 1, true);
          dataView(memory0).setBigInt64(arg5 + 16, toInt64(e), true);
          break;
        }
        case 'real': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg5 + 8, 2, true);
          dataView(memory0).setFloat64(arg5 + 16, +e, true);
          break;
        }
        case 'text': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg5 + 8, 3, true);
          var ptr5 = utf8Encode(e, realloc0, memory0);
          var len5 = utf8EncodedLen;
          dataView(memory0).setUint32(arg5 + 20, len5, true);
          dataView(memory0).setUint32(arg5 + 16, ptr5, true);
          break;
        }
        case 'blob': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg5 + 8, 4, true);
          var val6 = e;
          var len6 = val6.byteLength;
          var ptr6 = realloc0(0, 0, 1, len6 * 1);
          var src6 = new Uint8Array(val6.buffer || val6, val6.byteOffset, len6 * 1);
          (new Uint8Array(memory0.buffer, ptr6, len6 * 1)).set(src6);
          dataView(memory0).setUint32(arg5 + 20, len6, true);
          dataView(memory0).setUint32(arg5 + 16, ptr6, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant7.tag)}\` (received \`${variant7}\`) specified for \`SqlValue\``);
        }
      }
      break;
    }
    case 'err': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      var ptr8 = utf8Encode(e, realloc0, memory0);
      var len8 = utf8EncodedLen;
      dataView(memory0).setUint32(arg5 + 12, len8, true);
      dataView(memory0).setUint32(arg5 + 8, ptr8, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="scalar-call"][Instruction::Return]', {
    funcName: 'scalar-call',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline24(arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  var len4 = arg5;
  var base4 = arg4;
  var result4 = [];
  for (let i = 0; i < len4; i++) {
    const base = base4 + i * 16;
    let variant3;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant3= {
          tag: 'null',
        };
        break;
      }
      case 1: {
        variant3= {
          tag: 'integer',
          val: dataView(memory0).getBigInt64(base + 8, true)
        };
        break;
      }
      case 2: {
        variant3= {
          tag: 'real',
          val: dataView(memory0).getFloat64(base + 8, true)
        };
        break;
      }
      case 3: {
        var ptr1 = dataView(memory0).getUint32(base + 8, true);
        var len1 = dataView(memory0).getUint32(base + 12, true);
        var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
        variant3= {
          tag: 'text',
          val: result1
        };
        break;
      }
      case 4: {
        var ptr2 = dataView(memory0).getUint32(base + 8, true);
        var len2 = dataView(memory0).getUint32(base + 12, true);
        var result2 = new Uint8Array(memory0.buffer.slice(ptr2, ptr2 + len2 * 1));
        variant3= {
          tag: 'blob',
          val: result2
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for SqlValue');
      }
    }
    result4.push(variant3);
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-step"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'aggregate-step');
  let ret;
  try {
    ret = { tag: 'ok', val: aggregateStep(result0, BigInt.asUintN(64, arg2), BigInt.asUintN(64, arg3), result4)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-step"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg6 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg6 + 0, 1, true);
      var ptr5 = utf8Encode(e, realloc0, memory0);
      var len5 = utf8EncodedLen;
      dataView(memory0).setUint32(arg6 + 8, len5, true);
      dataView(memory0).setUint32(arg6 + 4, ptr5, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/dispatch@0.1.0", function="aggregate-step"][Instruction::Return]', {
    funcName: 'aggregate-step',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline25(arg0, arg1, arg2) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unload-extension"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'unload-extension');
  let ret;
  try {
    ret = { tag: 'ok', val: unloadExtension(result0)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unload-extension"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant3 = ret;
  switch (variant3.tag) {
    case 'ok': {
      const e = variant3.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant3.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var {code: v1_0, message: v1_1 } = e;
      dataView(memory0).setInt32(arg2 + 4, toInt32(v1_0), true);
      var ptr2 = utf8Encode(v1_1, realloc0, memory0);
      var len2 = utf8EncodedLen;
      dataView(memory0).setUint32(arg2 + 12, len2, true);
      dataView(memory0).setUint32(arg2 + 8, ptr2, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unload-extension"][Instruction::Return]', {
    funcName: 'unload-extension',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline26(arg0, arg1, arg2) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unregister-resolver"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'unregister-resolver');
  let ret;
  try {
    ret = { tag: 'ok', val: unregisterResolver(result0)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unregister-resolver"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant3 = ret;
  switch (variant3.tag) {
    case 'ok': {
      const e = variant3.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant3.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var {code: v1_0, message: v1_1 } = e;
      dataView(memory0).setInt32(arg2 + 4, toInt32(v1_0), true);
      var ptr2 = utf8Encode(v1_1, realloc0, memory0);
      var len2 = utf8EncodedLen;
      dataView(memory0).setUint32(arg2 + 12, len2, true);
      dataView(memory0).setUint32(arg2 + 8, ptr2, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="unregister-resolver"][Instruction::Return]', {
    funcName: 'unregister-resolver',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline27(arg0, arg1, arg2, arg3, arg4) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  var ptr1 = arg2;
  var len1 = arg3;
  var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-wasm-provider"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'register-wasm-provider');
  let ret;
  try {
    ret = { tag: 'ok', val: registerWasmProvider(result0, result1)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-wasm-provider"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant4 = ret;
  switch (variant4.tag) {
    case 'ok': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg4 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg4 + 0, 1, true);
      var {code: v2_0, message: v2_1 } = e;
      dataView(memory0).setInt32(arg4 + 4, toInt32(v2_0), true);
      var ptr3 = utf8Encode(v2_1, realloc0, memory0);
      var len3 = utf8EncodedLen;
      dataView(memory0).setUint32(arg4 + 12, len3, true);
      dataView(memory0).setUint32(arg4 + 8, ptr3, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-wasm-provider"][Instruction::Return]', {
    funcName: 'register-wasm-provider',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline28(arg0) {
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-resolvers"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'list-resolvers');
  const ret = listResolvers();
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-resolvers"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc0(0, 0, 4, len3 * 16);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 16;var [tuple0_0, tuple0_1] = e;
    var ptr1 = utf8Encode(tuple0_0, realloc0, memory0);
    var len1 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 4, len1, true);
    dataView(memory0).setUint32(base + 0, ptr1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc0, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 12, len2, true);
    dataView(memory0).setUint32(base + 8, ptr2, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-resolvers"][Instruction::Return]', {
    funcName: 'list-resolvers',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline29(arg0, arg1) {
  var ptr0 = dataView(memory0).getUint32(arg0 + 0, true);
  var len0 = dataView(memory0).getUint32(arg0 + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  let variant1;
  switch (dataView(memory0).getUint8(arg0 + 8, true)) {
    case 0: {
      variant1 = undefined;
      break;
    }
    case 1: {
      variant1 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 16, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant2;
  switch (dataView(memory0).getUint8(arg0 + 24, true)) {
    case 0: {
      variant2 = undefined;
      break;
    }
    case 1: {
      variant2 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 32, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant3;
  switch (dataView(memory0).getUint8(arg0 + 40, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      variant3 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 48, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant12;
  switch (dataView(memory0).getUint8(arg0 + 56, true)) {
    case 0: {
      variant12 = undefined;
      break;
    }
    case 1: {
      var len5 = dataView(memory0).getUint32(arg0 + 68, true);
      var base5 = dataView(memory0).getUint32(arg0 + 64, true);
      var result5 = [];
      for (let i = 0; i < len5; i++) {
        const base = base5 + i * 8;
        var ptr4 = dataView(memory0).getUint32(base + 0, true);
        var len4 = dataView(memory0).getUint32(base + 4, true);
        var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
        result5.push(result4);
      }
      let variant9;
      switch (dataView(memory0).getUint8(arg0 + 72, true)) {
        case 0: {
          variant9 = undefined;
          break;
        }
        case 1: {
          var len8 = dataView(memory0).getUint32(arg0 + 80, true);
          var base8 = dataView(memory0).getUint32(arg0 + 76, true);
          var result8 = [];
          for (let i = 0; i < len8; i++) {
            const base = base8 + i * 12;
            let variant7;
            switch (dataView(memory0).getUint8(base + 0, true)) {
              case 0: {
                variant7= {
                  tag: 'get',
                };
                break;
              }
              case 1: {
                variant7= {
                  tag: 'head',
                };
                break;
              }
              case 2: {
                variant7= {
                  tag: 'post',
                };
                break;
              }
              case 3: {
                variant7= {
                  tag: 'put',
                };
                break;
              }
              case 4: {
                variant7= {
                  tag: 'delete',
                };
                break;
              }
              case 5: {
                variant7= {
                  tag: 'connect',
                };
                break;
              }
              case 6: {
                variant7= {
                  tag: 'options',
                };
                break;
              }
              case 7: {
                variant7= {
                  tag: 'trace',
                };
                break;
              }
              case 8: {
                variant7= {
                  tag: 'patch',
                };
                break;
              }
              case 9: {
                var ptr6 = dataView(memory0).getUint32(base + 4, true);
                var len6 = dataView(memory0).getUint32(base + 8, true);
                var result6 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr6, len6));
                variant7= {
                  tag: 'other',
                  val: result6
                };
                break;
              }
              default: {
                throw new TypeError('invalid variant discriminant for Method');
              }
            }
            result8.push(variant7);
          }
          variant9 = result8;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant10;
      switch (dataView(memory0).getUint8(arg0 + 88, true)) {
        case 0: {
          variant10 = undefined;
          break;
        }
        case 1: {
          variant10 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 96, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant11;
      switch (dataView(memory0).getUint8(arg0 + 104, true)) {
        case 0: {
          variant11 = undefined;
          break;
        }
        case 1: {
          variant11 = dataView(memory0).getInt32(arg0 + 108, true) >>> 0;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant12 = {
        allowedHosts: result5,
        allowedMethods: variant9,
        maxBodyBytes: variant10,
        timeoutMs: variant11,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant18;
  switch (dataView(memory0).getUint8(arg0 + 112, true)) {
    case 0: {
      variant18 = undefined;
      break;
    }
    case 1: {
      var len14 = dataView(memory0).getUint32(arg0 + 124, true);
      var base14 = dataView(memory0).getUint32(arg0 + 120, true);
      var result14 = [];
      for (let i = 0; i < len14; i++) {
        const base = base14 + i * 8;
        var ptr13 = dataView(memory0).getUint32(base + 0, true);
        var len13 = dataView(memory0).getUint32(base + 4, true);
        var result13 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr13, len13));
        result14.push(result13);
      }
      var len16 = dataView(memory0).getUint32(arg0 + 132, true);
      var base16 = dataView(memory0).getUint32(arg0 + 128, true);
      var result16 = [];
      for (let i = 0; i < len16; i++) {
        const base = base16 + i * 8;
        var ptr15 = dataView(memory0).getUint32(base + 0, true);
        var len15 = dataView(memory0).getUint32(base + 4, true);
        var result15 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr15, len15));
        result16.push(result15);
      }
      let variant17;
      switch (dataView(memory0).getUint8(arg0 + 136, true)) {
        case 0: {
          variant17 = undefined;
          break;
        }
        case 1: {
          variant17 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 144, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant18 = {
        readablePrefixes: result14,
        writablePrefixes: result16,
        maxWriteBytesPerCall: variant17,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  var len20 = dataView(memory0).getUint32(arg0 + 156, true);
  var base20 = dataView(memory0).getUint32(arg0 + 152, true);
  var result20 = [];
  for (let i = 0; i < len20; i++) {
    const base = base20 + i * 1;
    let variant19;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant19= {
          tag: 'spi',
        };
        break;
      }
      case 1: {
        variant19= {
          tag: 'prepared',
        };
        break;
      }
      case 2: {
        variant19= {
          tag: 'transaction',
        };
        break;
      }
      case 3: {
        variant19= {
          tag: 'schema',
        };
        break;
      }
      case 4: {
        variant19= {
          tag: 'state',
        };
        break;
      }
      case 5: {
        variant19= {
          tag: 'cache',
        };
        break;
      }
      case 6: {
        variant19= {
          tag: 'random',
        };
        break;
      }
      case 7: {
        variant19= {
          tag: 'text',
        };
        break;
      }
      case 8: {
        variant19= {
          tag: 'hashing',
        };
        break;
      }
      case 9: {
        variant19= {
          tag: 'encoding',
        };
        break;
      }
      case 10: {
        variant19= {
          tag: 'http',
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for Capability');
      }
    }
    result20.push(variant19);
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'load-extension');
  let ret;
  try {
    ret = { tag: 'ok', val: loadExtension(result0, {
      fuelPerCall: variant1,
      memoryLimitBytes: variant2,
      epochDeadlineMs: variant3,
      httpPolicy: variant12,
      fsPolicy: variant18,
      grant: result20,
    })};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant39 = ret;
  switch (variant39.tag) {
    case 'ok': {
      const e = variant39.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var {name: v21_0, version: v21_1, scalarFunctions: v21_2, aggregateFunctions: v21_3, collations: v21_4, hasAuthorizer: v21_5, hasUpdateHook: v21_6, hasCommitHook: v21_7, declaredCapabilities: v21_8 } = e;
      var ptr22 = utf8Encode(v21_0, realloc0, memory0);
      var len22 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 8, len22, true);
      dataView(memory0).setUint32(arg1 + 4, ptr22, true);
      var ptr23 = utf8Encode(v21_1, realloc0, memory0);
      var len23 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 16, len23, true);
      dataView(memory0).setUint32(arg1 + 12, ptr23, true);
      var vec27 = v21_2;
      var len27 = vec27.length;
      var result27 = realloc0(0, 0, 8, len27 * 24);
      for (let i = 0; i < vec27.length; i++) {
        const e = vec27[i];
        const base = result27 + i * 24;var {id: v24_0, name: v24_1, numArgs: v24_2, funcFlags: v24_3 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v24_0), true);
        var ptr25 = utf8Encode(v24_1, realloc0, memory0);
        var len25 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len25, true);
        dataView(memory0).setUint32(base + 8, ptr25, true);
        dataView(memory0).setInt32(base + 16, toInt32(v24_2), true);
        let flags26 = 0;
        if (typeof v24_3 === 'object' && v24_3 !== null) {
          flags26 = Boolean(v24_3.deterministic) << 0 | Boolean(v24_3.directOnly) << 1 | Boolean(v24_3.innocuous) << 2;
        } else if (v24_3 !== null && v24_3!== undefined) {
          throw new TypeError('only an object, undefined or null can be converted to flags');
        }
        dataView(memory0).setInt8(base + 20, flags26, true);
      }
      dataView(memory0).setUint32(arg1 + 24, len27, true);
      dataView(memory0).setUint32(arg1 + 20, result27, true);
      var vec31 = v21_3;
      var len31 = vec31.length;
      var result31 = realloc0(0, 0, 8, len31 * 24);
      for (let i = 0; i < vec31.length; i++) {
        const e = vec31[i];
        const base = result31 + i * 24;var {id: v28_0, name: v28_1, numArgs: v28_2, funcFlags: v28_3, isWindow: v28_4 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v28_0), true);
        var ptr29 = utf8Encode(v28_1, realloc0, memory0);
        var len29 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len29, true);
        dataView(memory0).setUint32(base + 8, ptr29, true);
        dataView(memory0).setInt32(base + 16, toInt32(v28_2), true);
        let flags30 = 0;
        if (typeof v28_3 === 'object' && v28_3 !== null) {
          flags30 = Boolean(v28_3.deterministic) << 0 | Boolean(v28_3.directOnly) << 1 | Boolean(v28_3.innocuous) << 2;
        } else if (v28_3 !== null && v28_3!== undefined) {
          throw new TypeError('only an object, undefined or null can be converted to flags');
        }
        dataView(memory0).setInt8(base + 20, flags30, true);
        dataView(memory0).setInt8(base + 21, v28_4 ? 1 : 0, true);
      }
      dataView(memory0).setUint32(arg1 + 32, len31, true);
      dataView(memory0).setUint32(arg1 + 28, result31, true);
      var vec34 = v21_4;
      var len34 = vec34.length;
      var result34 = realloc0(0, 0, 8, len34 * 16);
      for (let i = 0; i < vec34.length; i++) {
        const e = vec34[i];
        const base = result34 + i * 16;var {id: v32_0, name: v32_1 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v32_0), true);
        var ptr33 = utf8Encode(v32_1, realloc0, memory0);
        var len33 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len33, true);
        dataView(memory0).setUint32(base + 8, ptr33, true);
      }
      dataView(memory0).setUint32(arg1 + 40, len34, true);
      dataView(memory0).setUint32(arg1 + 36, result34, true);
      dataView(memory0).setInt8(arg1 + 44, v21_5 ? 1 : 0, true);
      dataView(memory0).setInt8(arg1 + 45, v21_6 ? 1 : 0, true);
      dataView(memory0).setInt8(arg1 + 46, v21_7 ? 1 : 0, true);
      var vec36 = v21_8;
      var len36 = vec36.length;
      var result36 = realloc0(0, 0, 1, len36 * 1);
      for (let i = 0; i < vec36.length; i++) {
        const e = vec36[i];
        const base = result36 + i * 1;var variant35 = e;
        switch (variant35.tag) {
          case 'spi': {
            dataView(memory0).setInt8(base + 0, 0, true);
            break;
          }
          case 'prepared': {
            dataView(memory0).setInt8(base + 0, 1, true);
            break;
          }
          case 'transaction': {
            dataView(memory0).setInt8(base + 0, 2, true);
            break;
          }
          case 'schema': {
            dataView(memory0).setInt8(base + 0, 3, true);
            break;
          }
          case 'state': {
            dataView(memory0).setInt8(base + 0, 4, true);
            break;
          }
          case 'cache': {
            dataView(memory0).setInt8(base + 0, 5, true);
            break;
          }
          case 'random': {
            dataView(memory0).setInt8(base + 0, 6, true);
            break;
          }
          case 'text': {
            dataView(memory0).setInt8(base + 0, 7, true);
            break;
          }
          case 'hashing': {
            dataView(memory0).setInt8(base + 0, 8, true);
            break;
          }
          case 'encoding': {
            dataView(memory0).setInt8(base + 0, 9, true);
            break;
          }
          case 'http': {
            dataView(memory0).setInt8(base + 0, 10, true);
            break;
          }
          default: {
            throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant35.tag)}\` (received \`${variant35}\`) specified for \`Capability\``);
          }
        }
      }
      dataView(memory0).setUint32(arg1 + 52, len36, true);
      dataView(memory0).setUint32(arg1 + 48, result36, true);
      break;
    }
    case 'err': {
      const e = variant39.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var {code: v37_0, message: v37_1 } = e;
      dataView(memory0).setInt32(arg1 + 4, toInt32(v37_0), true);
      var ptr38 = utf8Encode(v37_1, realloc0, memory0);
      var len38 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 12, len38, true);
      dataView(memory0).setUint32(arg1 + 8, ptr38, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension"][Instruction::Return]', {
    funcName: 'load-extension',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline30(arg0) {
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-cache-uris"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'list-cache-uris');
  const ret = listCacheUris();
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-cache-uris"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc0(0, 0, 8, len3 * 24);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 24;var {uri: v0_0, hash: v0_1, fetchedAt: v0_2 } = e;
    var ptr1 = utf8Encode(v0_0, realloc0, memory0);
    var len1 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 4, len1, true);
    dataView(memory0).setUint32(base + 0, ptr1, true);
    var ptr2 = utf8Encode(v0_1, realloc0, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 12, len2, true);
    dataView(memory0).setUint32(base + 8, ptr2, true);
    dataView(memory0).setBigInt64(base + 16, toUint64(v0_2), true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="list-cache-uris"][Instruction::Return]', {
    funcName: 'list-cache-uris',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline31(arg0, arg1) {
  var ptr0 = dataView(memory0).getUint32(arg0 + 0, true);
  var len0 = dataView(memory0).getUint32(arg0 + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  var ptr1 = dataView(memory0).getUint32(arg0 + 8, true);
  var len1 = dataView(memory0).getUint32(arg0 + 12, true);
  var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
  let variant2;
  switch (dataView(memory0).getUint8(arg0 + 16, true)) {
    case 0: {
      variant2 = undefined;
      break;
    }
    case 1: {
      variant2 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 24, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant3;
  switch (dataView(memory0).getUint8(arg0 + 32, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      variant3 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 40, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant4;
  switch (dataView(memory0).getUint8(arg0 + 48, true)) {
    case 0: {
      variant4 = undefined;
      break;
    }
    case 1: {
      variant4 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 56, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant13;
  switch (dataView(memory0).getUint8(arg0 + 64, true)) {
    case 0: {
      variant13 = undefined;
      break;
    }
    case 1: {
      var len6 = dataView(memory0).getUint32(arg0 + 76, true);
      var base6 = dataView(memory0).getUint32(arg0 + 72, true);
      var result6 = [];
      for (let i = 0; i < len6; i++) {
        const base = base6 + i * 8;
        var ptr5 = dataView(memory0).getUint32(base + 0, true);
        var len5 = dataView(memory0).getUint32(base + 4, true);
        var result5 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr5, len5));
        result6.push(result5);
      }
      let variant10;
      switch (dataView(memory0).getUint8(arg0 + 80, true)) {
        case 0: {
          variant10 = undefined;
          break;
        }
        case 1: {
          var len9 = dataView(memory0).getUint32(arg0 + 88, true);
          var base9 = dataView(memory0).getUint32(arg0 + 84, true);
          var result9 = [];
          for (let i = 0; i < len9; i++) {
            const base = base9 + i * 12;
            let variant8;
            switch (dataView(memory0).getUint8(base + 0, true)) {
              case 0: {
                variant8= {
                  tag: 'get',
                };
                break;
              }
              case 1: {
                variant8= {
                  tag: 'head',
                };
                break;
              }
              case 2: {
                variant8= {
                  tag: 'post',
                };
                break;
              }
              case 3: {
                variant8= {
                  tag: 'put',
                };
                break;
              }
              case 4: {
                variant8= {
                  tag: 'delete',
                };
                break;
              }
              case 5: {
                variant8= {
                  tag: 'connect',
                };
                break;
              }
              case 6: {
                variant8= {
                  tag: 'options',
                };
                break;
              }
              case 7: {
                variant8= {
                  tag: 'trace',
                };
                break;
              }
              case 8: {
                variant8= {
                  tag: 'patch',
                };
                break;
              }
              case 9: {
                var ptr7 = dataView(memory0).getUint32(base + 4, true);
                var len7 = dataView(memory0).getUint32(base + 8, true);
                var result7 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr7, len7));
                variant8= {
                  tag: 'other',
                  val: result7
                };
                break;
              }
              default: {
                throw new TypeError('invalid variant discriminant for Method');
              }
            }
            result9.push(variant8);
          }
          variant10 = result9;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant11;
      switch (dataView(memory0).getUint8(arg0 + 96, true)) {
        case 0: {
          variant11 = undefined;
          break;
        }
        case 1: {
          variant11 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 104, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant12;
      switch (dataView(memory0).getUint8(arg0 + 112, true)) {
        case 0: {
          variant12 = undefined;
          break;
        }
        case 1: {
          variant12 = dataView(memory0).getInt32(arg0 + 116, true) >>> 0;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant13 = {
        allowedHosts: result6,
        allowedMethods: variant10,
        maxBodyBytes: variant11,
        timeoutMs: variant12,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant19;
  switch (dataView(memory0).getUint8(arg0 + 120, true)) {
    case 0: {
      variant19 = undefined;
      break;
    }
    case 1: {
      var len15 = dataView(memory0).getUint32(arg0 + 132, true);
      var base15 = dataView(memory0).getUint32(arg0 + 128, true);
      var result15 = [];
      for (let i = 0; i < len15; i++) {
        const base = base15 + i * 8;
        var ptr14 = dataView(memory0).getUint32(base + 0, true);
        var len14 = dataView(memory0).getUint32(base + 4, true);
        var result14 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr14, len14));
        result15.push(result14);
      }
      var len17 = dataView(memory0).getUint32(arg0 + 140, true);
      var base17 = dataView(memory0).getUint32(arg0 + 136, true);
      var result17 = [];
      for (let i = 0; i < len17; i++) {
        const base = base17 + i * 8;
        var ptr16 = dataView(memory0).getUint32(base + 0, true);
        var len16 = dataView(memory0).getUint32(base + 4, true);
        var result16 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr16, len16));
        result17.push(result16);
      }
      let variant18;
      switch (dataView(memory0).getUint8(arg0 + 144, true)) {
        case 0: {
          variant18 = undefined;
          break;
        }
        case 1: {
          variant18 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 152, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant19 = {
        readablePrefixes: result15,
        writablePrefixes: result17,
        maxWriteBytesPerCall: variant18,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  var len21 = dataView(memory0).getUint32(arg0 + 164, true);
  var base21 = dataView(memory0).getUint32(arg0 + 160, true);
  var result21 = [];
  for (let i = 0; i < len21; i++) {
    const base = base21 + i * 1;
    let variant20;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant20= {
          tag: 'spi',
        };
        break;
      }
      case 1: {
        variant20= {
          tag: 'prepared',
        };
        break;
      }
      case 2: {
        variant20= {
          tag: 'transaction',
        };
        break;
      }
      case 3: {
        variant20= {
          tag: 'schema',
        };
        break;
      }
      case 4: {
        variant20= {
          tag: 'state',
        };
        break;
      }
      case 5: {
        variant20= {
          tag: 'cache',
        };
        break;
      }
      case 6: {
        variant20= {
          tag: 'random',
        };
        break;
      }
      case 7: {
        variant20= {
          tag: 'text',
        };
        break;
      }
      case 8: {
        variant20= {
          tag: 'hashing',
        };
        break;
      }
      case 9: {
        variant20= {
          tag: 'encoding',
        };
        break;
      }
      case 10: {
        variant20= {
          tag: 'http',
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for Capability');
      }
    }
    result21.push(variant20);
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-resolver"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'register-resolver');
  let ret;
  try {
    ret = { tag: 'ok', val: registerResolver(result0, result1, {
      fuelPerCall: variant2,
      memoryLimitBytes: variant3,
      epochDeadlineMs: variant4,
      httpPolicy: variant13,
      fsPolicy: variant19,
      grant: result21,
    })};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-resolver"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant25 = ret;
  switch (variant25.tag) {
    case 'ok': {
      const e = variant25.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var ptr22 = utf8Encode(e, realloc0, memory0);
      var len22 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 8, len22, true);
      dataView(memory0).setUint32(arg1 + 4, ptr22, true);
      break;
    }
    case 'err': {
      const e = variant25.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var {code: v23_0, message: v23_1 } = e;
      dataView(memory0).setInt32(arg1 + 4, toInt32(v23_0), true);
      var ptr24 = utf8Encode(v23_1, realloc0, memory0);
      var len24 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 12, len24, true);
      dataView(memory0).setUint32(arg1 + 8, ptr24, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="register-resolver"][Instruction::Return]', {
    funcName: 'register-resolver',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline32(arg0, arg1) {
  var ptr0 = dataView(memory0).getUint32(arg0 + 0, true);
  var len0 = dataView(memory0).getUint32(arg0 + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  let variant1;
  switch (dataView(memory0).getUint8(arg0 + 8, true)) {
    case 0: {
      variant1 = undefined;
      break;
    }
    case 1: {
      variant1 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 16, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant2;
  switch (dataView(memory0).getUint8(arg0 + 24, true)) {
    case 0: {
      variant2 = undefined;
      break;
    }
    case 1: {
      variant2 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 32, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant3;
  switch (dataView(memory0).getUint8(arg0 + 40, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      variant3 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 48, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant12;
  switch (dataView(memory0).getUint8(arg0 + 56, true)) {
    case 0: {
      variant12 = undefined;
      break;
    }
    case 1: {
      var len5 = dataView(memory0).getUint32(arg0 + 68, true);
      var base5 = dataView(memory0).getUint32(arg0 + 64, true);
      var result5 = [];
      for (let i = 0; i < len5; i++) {
        const base = base5 + i * 8;
        var ptr4 = dataView(memory0).getUint32(base + 0, true);
        var len4 = dataView(memory0).getUint32(base + 4, true);
        var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
        result5.push(result4);
      }
      let variant9;
      switch (dataView(memory0).getUint8(arg0 + 72, true)) {
        case 0: {
          variant9 = undefined;
          break;
        }
        case 1: {
          var len8 = dataView(memory0).getUint32(arg0 + 80, true);
          var base8 = dataView(memory0).getUint32(arg0 + 76, true);
          var result8 = [];
          for (let i = 0; i < len8; i++) {
            const base = base8 + i * 12;
            let variant7;
            switch (dataView(memory0).getUint8(base + 0, true)) {
              case 0: {
                variant7= {
                  tag: 'get',
                };
                break;
              }
              case 1: {
                variant7= {
                  tag: 'head',
                };
                break;
              }
              case 2: {
                variant7= {
                  tag: 'post',
                };
                break;
              }
              case 3: {
                variant7= {
                  tag: 'put',
                };
                break;
              }
              case 4: {
                variant7= {
                  tag: 'delete',
                };
                break;
              }
              case 5: {
                variant7= {
                  tag: 'connect',
                };
                break;
              }
              case 6: {
                variant7= {
                  tag: 'options',
                };
                break;
              }
              case 7: {
                variant7= {
                  tag: 'trace',
                };
                break;
              }
              case 8: {
                variant7= {
                  tag: 'patch',
                };
                break;
              }
              case 9: {
                var ptr6 = dataView(memory0).getUint32(base + 4, true);
                var len6 = dataView(memory0).getUint32(base + 8, true);
                var result6 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr6, len6));
                variant7= {
                  tag: 'other',
                  val: result6
                };
                break;
              }
              default: {
                throw new TypeError('invalid variant discriminant for Method');
              }
            }
            result8.push(variant7);
          }
          variant9 = result8;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant10;
      switch (dataView(memory0).getUint8(arg0 + 88, true)) {
        case 0: {
          variant10 = undefined;
          break;
        }
        case 1: {
          variant10 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 96, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant11;
      switch (dataView(memory0).getUint8(arg0 + 104, true)) {
        case 0: {
          variant11 = undefined;
          break;
        }
        case 1: {
          variant11 = dataView(memory0).getInt32(arg0 + 108, true) >>> 0;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant12 = {
        allowedHosts: result5,
        allowedMethods: variant9,
        maxBodyBytes: variant10,
        timeoutMs: variant11,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant18;
  switch (dataView(memory0).getUint8(arg0 + 112, true)) {
    case 0: {
      variant18 = undefined;
      break;
    }
    case 1: {
      var len14 = dataView(memory0).getUint32(arg0 + 124, true);
      var base14 = dataView(memory0).getUint32(arg0 + 120, true);
      var result14 = [];
      for (let i = 0; i < len14; i++) {
        const base = base14 + i * 8;
        var ptr13 = dataView(memory0).getUint32(base + 0, true);
        var len13 = dataView(memory0).getUint32(base + 4, true);
        var result13 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr13, len13));
        result14.push(result13);
      }
      var len16 = dataView(memory0).getUint32(arg0 + 132, true);
      var base16 = dataView(memory0).getUint32(arg0 + 128, true);
      var result16 = [];
      for (let i = 0; i < len16; i++) {
        const base = base16 + i * 8;
        var ptr15 = dataView(memory0).getUint32(base + 0, true);
        var len15 = dataView(memory0).getUint32(base + 4, true);
        var result15 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr15, len15));
        result16.push(result15);
      }
      let variant17;
      switch (dataView(memory0).getUint8(arg0 + 136, true)) {
        case 0: {
          variant17 = undefined;
          break;
        }
        case 1: {
          variant17 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 144, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant18 = {
        readablePrefixes: result14,
        writablePrefixes: result16,
        maxWriteBytesPerCall: variant17,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  var len20 = dataView(memory0).getUint32(arg0 + 156, true);
  var base20 = dataView(memory0).getUint32(arg0 + 152, true);
  var result20 = [];
  for (let i = 0; i < len20; i++) {
    const base = base20 + i * 1;
    let variant19;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant19= {
          tag: 'spi',
        };
        break;
      }
      case 1: {
        variant19= {
          tag: 'prepared',
        };
        break;
      }
      case 2: {
        variant19= {
          tag: 'transaction',
        };
        break;
      }
      case 3: {
        variant19= {
          tag: 'schema',
        };
        break;
      }
      case 4: {
        variant19= {
          tag: 'state',
        };
        break;
      }
      case 5: {
        variant19= {
          tag: 'cache',
        };
        break;
      }
      case 6: {
        variant19= {
          tag: 'random',
        };
        break;
      }
      case 7: {
        variant19= {
          tag: 'text',
        };
        break;
      }
      case 8: {
        variant19= {
          tag: 'hashing',
        };
        break;
      }
      case 9: {
        variant19= {
          tag: 'encoding',
        };
        break;
      }
      case 10: {
        variant19= {
          tag: 'http',
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for Capability');
      }
    }
    result20.push(variant19);
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="run-fiji-function"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'run-fiji-function');
  let ret;
  try {
    ret = { tag: 'ok', val: runFijiFunction(result0, {
      fuelPerCall: variant1,
      memoryLimitBytes: variant2,
      epochDeadlineMs: variant3,
      httpPolicy: variant12,
      fsPolicy: variant18,
      grant: result20,
    })};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="run-fiji-function"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant24 = ret;
  switch (variant24.tag) {
    case 'ok': {
      const e = variant24.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var ptr21 = utf8Encode(e, realloc0, memory0);
      var len21 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 8, len21, true);
      dataView(memory0).setUint32(arg1 + 4, ptr21, true);
      break;
    }
    case 'err': {
      const e = variant24.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var {code: v22_0, message: v22_1 } = e;
      dataView(memory0).setInt32(arg1 + 4, toInt32(v22_0), true);
      var ptr23 = utf8Encode(v22_1, realloc0, memory0);
      var len23 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 12, len23, true);
      dataView(memory0).setUint32(arg1 + 8, ptr23, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="run-fiji-function"][Instruction::Return]', {
    funcName: 'run-fiji-function',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline33(arg0, arg1) {
  var ptr0 = dataView(memory0).getUint32(arg0 + 0, true);
  var len0 = dataView(memory0).getUint32(arg0 + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  let variant1;
  switch (dataView(memory0).getUint8(arg0 + 8, true)) {
    case 0: {
      variant1 = undefined;
      break;
    }
    case 1: {
      variant1 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 16, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant2;
  switch (dataView(memory0).getUint8(arg0 + 24, true)) {
    case 0: {
      variant2 = undefined;
      break;
    }
    case 1: {
      variant2 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 32, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant3;
  switch (dataView(memory0).getUint8(arg0 + 40, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      variant3 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 48, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant12;
  switch (dataView(memory0).getUint8(arg0 + 56, true)) {
    case 0: {
      variant12 = undefined;
      break;
    }
    case 1: {
      var len5 = dataView(memory0).getUint32(arg0 + 68, true);
      var base5 = dataView(memory0).getUint32(arg0 + 64, true);
      var result5 = [];
      for (let i = 0; i < len5; i++) {
        const base = base5 + i * 8;
        var ptr4 = dataView(memory0).getUint32(base + 0, true);
        var len4 = dataView(memory0).getUint32(base + 4, true);
        var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
        result5.push(result4);
      }
      let variant9;
      switch (dataView(memory0).getUint8(arg0 + 72, true)) {
        case 0: {
          variant9 = undefined;
          break;
        }
        case 1: {
          var len8 = dataView(memory0).getUint32(arg0 + 80, true);
          var base8 = dataView(memory0).getUint32(arg0 + 76, true);
          var result8 = [];
          for (let i = 0; i < len8; i++) {
            const base = base8 + i * 12;
            let variant7;
            switch (dataView(memory0).getUint8(base + 0, true)) {
              case 0: {
                variant7= {
                  tag: 'get',
                };
                break;
              }
              case 1: {
                variant7= {
                  tag: 'head',
                };
                break;
              }
              case 2: {
                variant7= {
                  tag: 'post',
                };
                break;
              }
              case 3: {
                variant7= {
                  tag: 'put',
                };
                break;
              }
              case 4: {
                variant7= {
                  tag: 'delete',
                };
                break;
              }
              case 5: {
                variant7= {
                  tag: 'connect',
                };
                break;
              }
              case 6: {
                variant7= {
                  tag: 'options',
                };
                break;
              }
              case 7: {
                variant7= {
                  tag: 'trace',
                };
                break;
              }
              case 8: {
                variant7= {
                  tag: 'patch',
                };
                break;
              }
              case 9: {
                var ptr6 = dataView(memory0).getUint32(base + 4, true);
                var len6 = dataView(memory0).getUint32(base + 8, true);
                var result6 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr6, len6));
                variant7= {
                  tag: 'other',
                  val: result6
                };
                break;
              }
              default: {
                throw new TypeError('invalid variant discriminant for Method');
              }
            }
            result8.push(variant7);
          }
          variant9 = result8;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant10;
      switch (dataView(memory0).getUint8(arg0 + 88, true)) {
        case 0: {
          variant10 = undefined;
          break;
        }
        case 1: {
          variant10 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 96, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant11;
      switch (dataView(memory0).getUint8(arg0 + 104, true)) {
        case 0: {
          variant11 = undefined;
          break;
        }
        case 1: {
          variant11 = dataView(memory0).getInt32(arg0 + 108, true) >>> 0;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant12 = {
        allowedHosts: result5,
        allowedMethods: variant9,
        maxBodyBytes: variant10,
        timeoutMs: variant11,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  let variant18;
  switch (dataView(memory0).getUint8(arg0 + 112, true)) {
    case 0: {
      variant18 = undefined;
      break;
    }
    case 1: {
      var len14 = dataView(memory0).getUint32(arg0 + 124, true);
      var base14 = dataView(memory0).getUint32(arg0 + 120, true);
      var result14 = [];
      for (let i = 0; i < len14; i++) {
        const base = base14 + i * 8;
        var ptr13 = dataView(memory0).getUint32(base + 0, true);
        var len13 = dataView(memory0).getUint32(base + 4, true);
        var result13 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr13, len13));
        result14.push(result13);
      }
      var len16 = dataView(memory0).getUint32(arg0 + 132, true);
      var base16 = dataView(memory0).getUint32(arg0 + 128, true);
      var result16 = [];
      for (let i = 0; i < len16; i++) {
        const base = base16 + i * 8;
        var ptr15 = dataView(memory0).getUint32(base + 0, true);
        var len15 = dataView(memory0).getUint32(base + 4, true);
        var result15 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr15, len15));
        result16.push(result15);
      }
      let variant17;
      switch (dataView(memory0).getUint8(arg0 + 136, true)) {
        case 0: {
          variant17 = undefined;
          break;
        }
        case 1: {
          variant17 = BigInt.asUintN(64, dataView(memory0).getBigInt64(arg0 + 144, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      variant18 = {
        readablePrefixes: result14,
        writablePrefixes: result16,
        maxWriteBytesPerCall: variant17,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  var len20 = dataView(memory0).getUint32(arg0 + 156, true);
  var base20 = dataView(memory0).getUint32(arg0 + 152, true);
  var result20 = [];
  for (let i = 0; i < len20; i++) {
    const base = base20 + i * 1;
    let variant19;
    switch (dataView(memory0).getUint8(base + 0, true)) {
      case 0: {
        variant19= {
          tag: 'spi',
        };
        break;
      }
      case 1: {
        variant19= {
          tag: 'prepared',
        };
        break;
      }
      case 2: {
        variant19= {
          tag: 'transaction',
        };
        break;
      }
      case 3: {
        variant19= {
          tag: 'schema',
        };
        break;
      }
      case 4: {
        variant19= {
          tag: 'state',
        };
        break;
      }
      case 5: {
        variant19= {
          tag: 'cache',
        };
        break;
      }
      case 6: {
        variant19= {
          tag: 'random',
        };
        break;
      }
      case 7: {
        variant19= {
          tag: 'text',
        };
        break;
      }
      case 8: {
        variant19= {
          tag: 'hashing',
        };
        break;
      }
      case 9: {
        variant19= {
          tag: 'encoding',
        };
        break;
      }
      case 10: {
        variant19= {
          tag: 'http',
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for Capability');
      }
    }
    result20.push(variant19);
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension-from-uri"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'load-extension-from-uri');
  let ret;
  try {
    ret = { tag: 'ok', val: loadExtensionFromUri(result0, {
      fuelPerCall: variant1,
      memoryLimitBytes: variant2,
      epochDeadlineMs: variant3,
      httpPolicy: variant12,
      fsPolicy: variant18,
      grant: result20,
    })};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension-from-uri"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant39 = ret;
  switch (variant39.tag) {
    case 'ok': {
      const e = variant39.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var {name: v21_0, version: v21_1, scalarFunctions: v21_2, aggregateFunctions: v21_3, collations: v21_4, hasAuthorizer: v21_5, hasUpdateHook: v21_6, hasCommitHook: v21_7, declaredCapabilities: v21_8 } = e;
      var ptr22 = utf8Encode(v21_0, realloc0, memory0);
      var len22 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 8, len22, true);
      dataView(memory0).setUint32(arg1 + 4, ptr22, true);
      var ptr23 = utf8Encode(v21_1, realloc0, memory0);
      var len23 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 16, len23, true);
      dataView(memory0).setUint32(arg1 + 12, ptr23, true);
      var vec27 = v21_2;
      var len27 = vec27.length;
      var result27 = realloc0(0, 0, 8, len27 * 24);
      for (let i = 0; i < vec27.length; i++) {
        const e = vec27[i];
        const base = result27 + i * 24;var {id: v24_0, name: v24_1, numArgs: v24_2, funcFlags: v24_3 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v24_0), true);
        var ptr25 = utf8Encode(v24_1, realloc0, memory0);
        var len25 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len25, true);
        dataView(memory0).setUint32(base + 8, ptr25, true);
        dataView(memory0).setInt32(base + 16, toInt32(v24_2), true);
        let flags26 = 0;
        if (typeof v24_3 === 'object' && v24_3 !== null) {
          flags26 = Boolean(v24_3.deterministic) << 0 | Boolean(v24_3.directOnly) << 1 | Boolean(v24_3.innocuous) << 2;
        } else if (v24_3 !== null && v24_3!== undefined) {
          throw new TypeError('only an object, undefined or null can be converted to flags');
        }
        dataView(memory0).setInt8(base + 20, flags26, true);
      }
      dataView(memory0).setUint32(arg1 + 24, len27, true);
      dataView(memory0).setUint32(arg1 + 20, result27, true);
      var vec31 = v21_3;
      var len31 = vec31.length;
      var result31 = realloc0(0, 0, 8, len31 * 24);
      for (let i = 0; i < vec31.length; i++) {
        const e = vec31[i];
        const base = result31 + i * 24;var {id: v28_0, name: v28_1, numArgs: v28_2, funcFlags: v28_3, isWindow: v28_4 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v28_0), true);
        var ptr29 = utf8Encode(v28_1, realloc0, memory0);
        var len29 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len29, true);
        dataView(memory0).setUint32(base + 8, ptr29, true);
        dataView(memory0).setInt32(base + 16, toInt32(v28_2), true);
        let flags30 = 0;
        if (typeof v28_3 === 'object' && v28_3 !== null) {
          flags30 = Boolean(v28_3.deterministic) << 0 | Boolean(v28_3.directOnly) << 1 | Boolean(v28_3.innocuous) << 2;
        } else if (v28_3 !== null && v28_3!== undefined) {
          throw new TypeError('only an object, undefined or null can be converted to flags');
        }
        dataView(memory0).setInt8(base + 20, flags30, true);
        dataView(memory0).setInt8(base + 21, v28_4 ? 1 : 0, true);
      }
      dataView(memory0).setUint32(arg1 + 32, len31, true);
      dataView(memory0).setUint32(arg1 + 28, result31, true);
      var vec34 = v21_4;
      var len34 = vec34.length;
      var result34 = realloc0(0, 0, 8, len34 * 16);
      for (let i = 0; i < vec34.length; i++) {
        const e = vec34[i];
        const base = result34 + i * 16;var {id: v32_0, name: v32_1 } = e;
        dataView(memory0).setBigInt64(base + 0, toUint64(v32_0), true);
        var ptr33 = utf8Encode(v32_1, realloc0, memory0);
        var len33 = utf8EncodedLen;
        dataView(memory0).setUint32(base + 12, len33, true);
        dataView(memory0).setUint32(base + 8, ptr33, true);
      }
      dataView(memory0).setUint32(arg1 + 40, len34, true);
      dataView(memory0).setUint32(arg1 + 36, result34, true);
      dataView(memory0).setInt8(arg1 + 44, v21_5 ? 1 : 0, true);
      dataView(memory0).setInt8(arg1 + 45, v21_6 ? 1 : 0, true);
      dataView(memory0).setInt8(arg1 + 46, v21_7 ? 1 : 0, true);
      var vec36 = v21_8;
      var len36 = vec36.length;
      var result36 = realloc0(0, 0, 1, len36 * 1);
      for (let i = 0; i < vec36.length; i++) {
        const e = vec36[i];
        const base = result36 + i * 1;var variant35 = e;
        switch (variant35.tag) {
          case 'spi': {
            dataView(memory0).setInt8(base + 0, 0, true);
            break;
          }
          case 'prepared': {
            dataView(memory0).setInt8(base + 0, 1, true);
            break;
          }
          case 'transaction': {
            dataView(memory0).setInt8(base + 0, 2, true);
            break;
          }
          case 'schema': {
            dataView(memory0).setInt8(base + 0, 3, true);
            break;
          }
          case 'state': {
            dataView(memory0).setInt8(base + 0, 4, true);
            break;
          }
          case 'cache': {
            dataView(memory0).setInt8(base + 0, 5, true);
            break;
          }
          case 'random': {
            dataView(memory0).setInt8(base + 0, 6, true);
            break;
          }
          case 'text': {
            dataView(memory0).setInt8(base + 0, 7, true);
            break;
          }
          case 'hashing': {
            dataView(memory0).setInt8(base + 0, 8, true);
            break;
          }
          case 'encoding': {
            dataView(memory0).setInt8(base + 0, 9, true);
            break;
          }
          case 'http': {
            dataView(memory0).setInt8(base + 0, 10, true);
            break;
          }
          default: {
            throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant35.tag)}\` (received \`${variant35}\`) specified for \`Capability\``);
          }
        }
      }
      dataView(memory0).setUint32(arg1 + 52, len36, true);
      dataView(memory0).setUint32(arg1 + 48, result36, true);
      break;
    }
    case 'err': {
      const e = variant39.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var {code: v37_0, message: v37_1 } = e;
      dataView(memory0).setInt32(arg1 + 4, toInt32(v37_0), true);
      var ptr38 = utf8Encode(v37_1, realloc0, memory0);
      var len38 = utf8EncodedLen;
      dataView(memory0).setUint32(arg1 + 12, len38, true);
      dataView(memory0).setUint32(arg1 + 8, ptr38, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="sqlite:wasm/extension-loader@0.1.0", function="load-extension-from-uri"][Instruction::Return]', {
    funcName: 'load-extension-from-uri',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline34(arg0) {
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-arguments"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-arguments');
  const ret = getArguments();
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-arguments"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var vec1 = ret;
  var len1 = vec1.length;
  var result1 = realloc0(0, 0, 4, len1 * 8);
  for (let i = 0; i < vec1.length; i++) {
    const e = vec1[i];
    const base = result1 + i * 8;var ptr0 = utf8Encode(e, realloc0, memory0);
    var len0 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 4, len0, true);
    dataView(memory0).setUint32(base + 0, ptr0, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len1, true);
  dataView(memory0).setUint32(arg0 + 0, result1, true);
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-arguments"][Instruction::Return]', {
    funcName: 'get-arguments',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable0 = [T_FLAG, 0];
const captureTable0= new Map();
let captureCnt0 = 0;
handleTables[0] = handleTable0;

function trampoline35(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable2[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable2.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(InputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.blocking-read"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]input-stream.blocking-read');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingRead(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.blocking-read"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      var val3 = e;
      var len3 = val3.byteLength;
      var ptr3 = realloc0(0, 0, 1, len3 * 1);
      var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
      (new Uint8Array(memory0.buffer, ptr3, len3 * 1)).set(src3);
      dataView(memory0).setUint32(arg2 + 8, len3, true);
      dataView(memory0).setUint32(arg2 + 4, ptr3, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var variant5 = e;
      switch (variant5.tag) {
        case 'last-operation-failed': {
          const e = variant5.val;
          dataView(memory0).setInt8(arg2 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle4 = e[symbolRscHandle];
          if (!handle4) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle4 = rscTableCreateOwn(handleTable0, rep);
          }
          dataView(memory0).setInt32(arg2 + 8, handle4, true);
          break;
        }
        case 'closed': {
          dataView(memory0).setInt8(arg2 + 4, 1, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant5.tag)}\` (received \`${variant5}\`) specified for \`StreamError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]input-stream.blocking-read"][Instruction::Return]', {
    funcName: '[method]input-stream.blocking-read',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline36(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.check-write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.check-write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.checkWrite()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.check-write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      dataView(memory0).setBigInt64(arg1 + 8, toUint64(e), true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var variant4 = e;
      switch (variant4.tag) {
        case 'last-operation-failed': {
          const e = variant4.val;
          dataView(memory0).setInt8(arg1 + 8, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle3 = e[symbolRscHandle];
          if (!handle3) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle3 = rscTableCreateOwn(handleTable0, rep);
          }
          dataView(memory0).setInt32(arg1 + 12, handle3, true);
          break;
        }
        case 'closed': {
          dataView(memory0).setInt8(arg1 + 8, 1, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant4.tag)}\` (received \`${variant4}\`) specified for \`StreamError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.check-write"][Instruction::Return]', {
    funcName: '[method]output-stream.check-write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline37(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = new Uint8Array(memory0.buffer.slice(ptr3, ptr3 + len3 * 1));
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.write(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var variant5 = e;
      switch (variant5.tag) {
        case 'last-operation-failed': {
          const e = variant5.val;
          dataView(memory0).setInt8(arg3 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle4 = e[symbolRscHandle];
          if (!handle4) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle4 = rscTableCreateOwn(handleTable0, rep);
          }
          dataView(memory0).setInt32(arg3 + 8, handle4, true);
          break;
        }
        case 'closed': {
          dataView(memory0).setInt8(arg3 + 4, 1, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant5.tag)}\` (received \`${variant5}\`) specified for \`StreamError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.write"][Instruction::Return]', {
    funcName: '[method]output-stream.write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline38(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.blocking-flush');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingFlush()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var variant4 = e;
      switch (variant4.tag) {
        case 'last-operation-failed': {
          const e = variant4.val;
          dataView(memory0).setInt8(arg1 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle3 = e[symbolRscHandle];
          if (!handle3) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle3 = rscTableCreateOwn(handleTable0, rep);
          }
          dataView(memory0).setInt32(arg1 + 8, handle3, true);
          break;
        }
        case 'closed': {
          dataView(memory0).setInt8(arg1 + 4, 1, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant4.tag)}\` (received \`${variant4}\`) specified for \`StreamError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:io/streams@0.2.6", function="[method]output-stream.blocking-flush"][Instruction::Return]', {
    funcName: '[method]output-stream.blocking-flush',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable6 = [T_FLAG, 0];
const captureTable6= new Map();
let captureCnt6 = 0;
handleTables[6] = handleTable6;

function trampoline39(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.read-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.read-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.readViaStream(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.read-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      if (!(e instanceof InputStream)) {
        throw new TypeError('Resource error: Not a valid "InputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt2;
        captureTable2.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable2, rep);
      }
      dataView(memory0).setInt32(arg2 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg2 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.read-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.read-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline40(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.write-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.writeViaStream(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      if (!(e instanceof OutputStream)) {
        throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt3;
        captureTable3.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable3, rep);
      }
      dataView(memory0).setInt32(arg2 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg2 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.write-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.write-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline41(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.append-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.appendViaStream()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      if (!(e instanceof OutputStream)) {
        throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt3;
        captureTable3.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable3, rep);
      }
      dataView(memory0).setInt32(arg1 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg1 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.append-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.append-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline42(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.get-flags"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.get-flags');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.getFlags()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.get-flags"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      let flags3 = 0;
      if (typeof e === 'object' && e !== null) {
        flags3 = Boolean(e.read) << 0 | Boolean(e.write) << 1 | Boolean(e.fileIntegritySync) << 2 | Boolean(e.dataIntegritySync) << 3 | Boolean(e.requestedWriteSync) << 4 | Boolean(e.mutateDirectory) << 5;
      } else if (e !== null && e!== undefined) {
        throw new TypeError('only an object, undefined or null can be converted to flags');
      }
      dataView(memory0).setInt8(arg1 + 1, flags3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg1 + 1, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.get-flags"][Instruction::Return]', {
    funcName: '[method]descriptor.get-flags',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline43(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-size"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.set-size');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.setSize(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-size"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant4 = ret;
  switch (variant4.tag) {
    case 'ok': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var val3 = e;
      let enum3;
      switch (val3) {
        case 'access': {
          enum3 = 0;
          break;
        }
        case 'would-block': {
          enum3 = 1;
          break;
        }
        case 'already': {
          enum3 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum3 = 3;
          break;
        }
        case 'busy': {
          enum3 = 4;
          break;
        }
        case 'deadlock': {
          enum3 = 5;
          break;
        }
        case 'quota': {
          enum3 = 6;
          break;
        }
        case 'exist': {
          enum3 = 7;
          break;
        }
        case 'file-too-large': {
          enum3 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum3 = 9;
          break;
        }
        case 'in-progress': {
          enum3 = 10;
          break;
        }
        case 'interrupted': {
          enum3 = 11;
          break;
        }
        case 'invalid': {
          enum3 = 12;
          break;
        }
        case 'io': {
          enum3 = 13;
          break;
        }
        case 'is-directory': {
          enum3 = 14;
          break;
        }
        case 'loop': {
          enum3 = 15;
          break;
        }
        case 'too-many-links': {
          enum3 = 16;
          break;
        }
        case 'message-size': {
          enum3 = 17;
          break;
        }
        case 'name-too-long': {
          enum3 = 18;
          break;
        }
        case 'no-device': {
          enum3 = 19;
          break;
        }
        case 'no-entry': {
          enum3 = 20;
          break;
        }
        case 'no-lock': {
          enum3 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum3 = 22;
          break;
        }
        case 'insufficient-space': {
          enum3 = 23;
          break;
        }
        case 'not-directory': {
          enum3 = 24;
          break;
        }
        case 'not-empty': {
          enum3 = 25;
          break;
        }
        case 'not-recoverable': {
          enum3 = 26;
          break;
        }
        case 'unsupported': {
          enum3 = 27;
          break;
        }
        case 'no-tty': {
          enum3 = 28;
          break;
        }
        case 'no-such-device': {
          enum3 = 29;
          break;
        }
        case 'overflow': {
          enum3 = 30;
          break;
        }
        case 'not-permitted': {
          enum3 = 31;
          break;
        }
        case 'pipe': {
          enum3 = 32;
          break;
        }
        case 'read-only': {
          enum3 = 33;
          break;
        }
        case 'invalid-seek': {
          enum3 = 34;
          break;
        }
        case 'text-file-busy': {
          enum3 = 35;
          break;
        }
        case 'cross-device': {
          enum3 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val3}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg2 + 1, enum3, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-size"][Instruction::Return]', {
    funcName: '[method]descriptor.set-size',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline44(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.sync"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.sync');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.sync()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.sync"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant4 = ret;
  switch (variant4.tag) {
    case 'ok': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant4.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var val3 = e;
      let enum3;
      switch (val3) {
        case 'access': {
          enum3 = 0;
          break;
        }
        case 'would-block': {
          enum3 = 1;
          break;
        }
        case 'already': {
          enum3 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum3 = 3;
          break;
        }
        case 'busy': {
          enum3 = 4;
          break;
        }
        case 'deadlock': {
          enum3 = 5;
          break;
        }
        case 'quota': {
          enum3 = 6;
          break;
        }
        case 'exist': {
          enum3 = 7;
          break;
        }
        case 'file-too-large': {
          enum3 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum3 = 9;
          break;
        }
        case 'in-progress': {
          enum3 = 10;
          break;
        }
        case 'interrupted': {
          enum3 = 11;
          break;
        }
        case 'invalid': {
          enum3 = 12;
          break;
        }
        case 'io': {
          enum3 = 13;
          break;
        }
        case 'is-directory': {
          enum3 = 14;
          break;
        }
        case 'loop': {
          enum3 = 15;
          break;
        }
        case 'too-many-links': {
          enum3 = 16;
          break;
        }
        case 'message-size': {
          enum3 = 17;
          break;
        }
        case 'name-too-long': {
          enum3 = 18;
          break;
        }
        case 'no-device': {
          enum3 = 19;
          break;
        }
        case 'no-entry': {
          enum3 = 20;
          break;
        }
        case 'no-lock': {
          enum3 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum3 = 22;
          break;
        }
        case 'insufficient-space': {
          enum3 = 23;
          break;
        }
        case 'not-directory': {
          enum3 = 24;
          break;
        }
        case 'not-empty': {
          enum3 = 25;
          break;
        }
        case 'not-recoverable': {
          enum3 = 26;
          break;
        }
        case 'unsupported': {
          enum3 = 27;
          break;
        }
        case 'no-tty': {
          enum3 = 28;
          break;
        }
        case 'no-such-device': {
          enum3 = 29;
          break;
        }
        case 'overflow': {
          enum3 = 30;
          break;
        }
        case 'not-permitted': {
          enum3 = 31;
          break;
        }
        case 'pipe': {
          enum3 = 32;
          break;
        }
        case 'read-only': {
          enum3 = 33;
          break;
        }
        case 'invalid-seek': {
          enum3 = 34;
          break;
        }
        case 'text-file-busy': {
          enum3 = 35;
          break;
        }
        case 'cross-device': {
          enum3 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val3}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg1 + 1, enum3, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.sync"][Instruction::Return]', {
    funcName: '[method]descriptor.sync',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline45(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.create-directory-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.create-directory-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.createDirectoryAt(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.create-directory-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg3 + 1, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.create-directory-at"][Instruction::Return]', {
    funcName: '[method]descriptor.create-directory-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline46(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.stat');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.stat()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant12 = ret;
  switch (variant12.tag) {
    case 'ok': {
      const e = variant12.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var {type: v3_0, linkCount: v3_1, size: v3_2, dataAccessTimestamp: v3_3, dataModificationTimestamp: v3_4, statusChangeTimestamp: v3_5 } = e;
      var val4 = v3_0;
      let enum4;
      switch (val4) {
        case 'unknown': {
          enum4 = 0;
          break;
        }
        case 'block-device': {
          enum4 = 1;
          break;
        }
        case 'character-device': {
          enum4 = 2;
          break;
        }
        case 'directory': {
          enum4 = 3;
          break;
        }
        case 'fifo': {
          enum4 = 4;
          break;
        }
        case 'symbolic-link': {
          enum4 = 5;
          break;
        }
        case 'regular-file': {
          enum4 = 6;
          break;
        }
        case 'socket': {
          enum4 = 7;
          break;
        }
        default: {
          if ((v3_0) instanceof Error) {
            console.error(v3_0);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of descriptor-type`);
        }
      }
      dataView(memory0).setInt8(arg1 + 8, enum4, true);
      dataView(memory0).setBigInt64(arg1 + 16, toUint64(v3_1), true);
      dataView(memory0).setBigInt64(arg1 + 24, toUint64(v3_2), true);
      var variant6 = v3_3;
      if (variant6 === null || variant6=== undefined) {
        dataView(memory0).setInt8(arg1 + 32, 0, true);
      } else {
        const e = variant6;
        dataView(memory0).setInt8(arg1 + 32, 1, true);
        var {seconds: v5_0, nanoseconds: v5_1 } = e;
        dataView(memory0).setBigInt64(arg1 + 40, toUint64(v5_0), true);
        dataView(memory0).setInt32(arg1 + 48, toUint32(v5_1), true);
      }
      var variant8 = v3_4;
      if (variant8 === null || variant8=== undefined) {
        dataView(memory0).setInt8(arg1 + 56, 0, true);
      } else {
        const e = variant8;
        dataView(memory0).setInt8(arg1 + 56, 1, true);
        var {seconds: v7_0, nanoseconds: v7_1 } = e;
        dataView(memory0).setBigInt64(arg1 + 64, toUint64(v7_0), true);
        dataView(memory0).setInt32(arg1 + 72, toUint32(v7_1), true);
      }
      var variant10 = v3_5;
      if (variant10 === null || variant10=== undefined) {
        dataView(memory0).setInt8(arg1 + 80, 0, true);
      } else {
        const e = variant10;
        dataView(memory0).setInt8(arg1 + 80, 1, true);
        var {seconds: v9_0, nanoseconds: v9_1 } = e;
        dataView(memory0).setBigInt64(arg1 + 88, toUint64(v9_0), true);
        dataView(memory0).setInt32(arg1 + 96, toUint32(v9_1), true);
      }
      break;
    }
    case 'err': {
      const e = variant12.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var val11 = e;
      let enum11;
      switch (val11) {
        case 'access': {
          enum11 = 0;
          break;
        }
        case 'would-block': {
          enum11 = 1;
          break;
        }
        case 'already': {
          enum11 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum11 = 3;
          break;
        }
        case 'busy': {
          enum11 = 4;
          break;
        }
        case 'deadlock': {
          enum11 = 5;
          break;
        }
        case 'quota': {
          enum11 = 6;
          break;
        }
        case 'exist': {
          enum11 = 7;
          break;
        }
        case 'file-too-large': {
          enum11 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum11 = 9;
          break;
        }
        case 'in-progress': {
          enum11 = 10;
          break;
        }
        case 'interrupted': {
          enum11 = 11;
          break;
        }
        case 'invalid': {
          enum11 = 12;
          break;
        }
        case 'io': {
          enum11 = 13;
          break;
        }
        case 'is-directory': {
          enum11 = 14;
          break;
        }
        case 'loop': {
          enum11 = 15;
          break;
        }
        case 'too-many-links': {
          enum11 = 16;
          break;
        }
        case 'message-size': {
          enum11 = 17;
          break;
        }
        case 'name-too-long': {
          enum11 = 18;
          break;
        }
        case 'no-device': {
          enum11 = 19;
          break;
        }
        case 'no-entry': {
          enum11 = 20;
          break;
        }
        case 'no-lock': {
          enum11 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum11 = 22;
          break;
        }
        case 'insufficient-space': {
          enum11 = 23;
          break;
        }
        case 'not-directory': {
          enum11 = 24;
          break;
        }
        case 'not-empty': {
          enum11 = 25;
          break;
        }
        case 'not-recoverable': {
          enum11 = 26;
          break;
        }
        case 'unsupported': {
          enum11 = 27;
          break;
        }
        case 'no-tty': {
          enum11 = 28;
          break;
        }
        case 'no-such-device': {
          enum11 = 29;
          break;
        }
        case 'overflow': {
          enum11 = 30;
          break;
        }
        case 'not-permitted': {
          enum11 = 31;
          break;
        }
        case 'pipe': {
          enum11 = 32;
          break;
        }
        case 'read-only': {
          enum11 = 33;
          break;
        }
        case 'invalid-seek': {
          enum11 = 34;
          break;
        }
        case 'text-file-busy': {
          enum11 = 35;
          break;
        }
        case 'cross-device': {
          enum11 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val11}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg1 + 8, enum11, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat"][Instruction::Return]', {
    funcName: '[method]descriptor.stat',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline47(arg0, arg1, arg2, arg3, arg4) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  if ((arg1 & 4294967294) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags3 = {
    symlinkFollow: Boolean(arg1 & 1),
  };
  var ptr4 = arg2;
  var len4 = arg3;
  var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.stat-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.statAt(flags3, result4)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant14 = ret;
  switch (variant14.tag) {
    case 'ok': {
      const e = variant14.val;
      dataView(memory0).setInt8(arg4 + 0, 0, true);
      var {type: v5_0, linkCount: v5_1, size: v5_2, dataAccessTimestamp: v5_3, dataModificationTimestamp: v5_4, statusChangeTimestamp: v5_5 } = e;
      var val6 = v5_0;
      let enum6;
      switch (val6) {
        case 'unknown': {
          enum6 = 0;
          break;
        }
        case 'block-device': {
          enum6 = 1;
          break;
        }
        case 'character-device': {
          enum6 = 2;
          break;
        }
        case 'directory': {
          enum6 = 3;
          break;
        }
        case 'fifo': {
          enum6 = 4;
          break;
        }
        case 'symbolic-link': {
          enum6 = 5;
          break;
        }
        case 'regular-file': {
          enum6 = 6;
          break;
        }
        case 'socket': {
          enum6 = 7;
          break;
        }
        default: {
          if ((v5_0) instanceof Error) {
            console.error(v5_0);
          }
          
          throw new TypeError(`"${val6}" is not one of the cases of descriptor-type`);
        }
      }
      dataView(memory0).setInt8(arg4 + 8, enum6, true);
      dataView(memory0).setBigInt64(arg4 + 16, toUint64(v5_1), true);
      dataView(memory0).setBigInt64(arg4 + 24, toUint64(v5_2), true);
      var variant8 = v5_3;
      if (variant8 === null || variant8=== undefined) {
        dataView(memory0).setInt8(arg4 + 32, 0, true);
      } else {
        const e = variant8;
        dataView(memory0).setInt8(arg4 + 32, 1, true);
        var {seconds: v7_0, nanoseconds: v7_1 } = e;
        dataView(memory0).setBigInt64(arg4 + 40, toUint64(v7_0), true);
        dataView(memory0).setInt32(arg4 + 48, toUint32(v7_1), true);
      }
      var variant10 = v5_4;
      if (variant10 === null || variant10=== undefined) {
        dataView(memory0).setInt8(arg4 + 56, 0, true);
      } else {
        const e = variant10;
        dataView(memory0).setInt8(arg4 + 56, 1, true);
        var {seconds: v9_0, nanoseconds: v9_1 } = e;
        dataView(memory0).setBigInt64(arg4 + 64, toUint64(v9_0), true);
        dataView(memory0).setInt32(arg4 + 72, toUint32(v9_1), true);
      }
      var variant12 = v5_5;
      if (variant12 === null || variant12=== undefined) {
        dataView(memory0).setInt8(arg4 + 80, 0, true);
      } else {
        const e = variant12;
        dataView(memory0).setInt8(arg4 + 80, 1, true);
        var {seconds: v11_0, nanoseconds: v11_1 } = e;
        dataView(memory0).setBigInt64(arg4 + 88, toUint64(v11_0), true);
        dataView(memory0).setInt32(arg4 + 96, toUint32(v11_1), true);
      }
      break;
    }
    case 'err': {
      const e = variant14.val;
      dataView(memory0).setInt8(arg4 + 0, 1, true);
      var val13 = e;
      let enum13;
      switch (val13) {
        case 'access': {
          enum13 = 0;
          break;
        }
        case 'would-block': {
          enum13 = 1;
          break;
        }
        case 'already': {
          enum13 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum13 = 3;
          break;
        }
        case 'busy': {
          enum13 = 4;
          break;
        }
        case 'deadlock': {
          enum13 = 5;
          break;
        }
        case 'quota': {
          enum13 = 6;
          break;
        }
        case 'exist': {
          enum13 = 7;
          break;
        }
        case 'file-too-large': {
          enum13 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum13 = 9;
          break;
        }
        case 'in-progress': {
          enum13 = 10;
          break;
        }
        case 'interrupted': {
          enum13 = 11;
          break;
        }
        case 'invalid': {
          enum13 = 12;
          break;
        }
        case 'io': {
          enum13 = 13;
          break;
        }
        case 'is-directory': {
          enum13 = 14;
          break;
        }
        case 'loop': {
          enum13 = 15;
          break;
        }
        case 'too-many-links': {
          enum13 = 16;
          break;
        }
        case 'message-size': {
          enum13 = 17;
          break;
        }
        case 'name-too-long': {
          enum13 = 18;
          break;
        }
        case 'no-device': {
          enum13 = 19;
          break;
        }
        case 'no-entry': {
          enum13 = 20;
          break;
        }
        case 'no-lock': {
          enum13 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum13 = 22;
          break;
        }
        case 'insufficient-space': {
          enum13 = 23;
          break;
        }
        case 'not-directory': {
          enum13 = 24;
          break;
        }
        case 'not-empty': {
          enum13 = 25;
          break;
        }
        case 'not-recoverable': {
          enum13 = 26;
          break;
        }
        case 'unsupported': {
          enum13 = 27;
          break;
        }
        case 'no-tty': {
          enum13 = 28;
          break;
        }
        case 'no-such-device': {
          enum13 = 29;
          break;
        }
        case 'overflow': {
          enum13 = 30;
          break;
        }
        case 'not-permitted': {
          enum13 = 31;
          break;
        }
        case 'pipe': {
          enum13 = 32;
          break;
        }
        case 'read-only': {
          enum13 = 33;
          break;
        }
        case 'invalid-seek': {
          enum13 = 34;
          break;
        }
        case 'text-file-busy': {
          enum13 = 35;
          break;
        }
        case 'cross-device': {
          enum13 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val13}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg4 + 8, enum13, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.stat-at"][Instruction::Return]', {
    funcName: '[method]descriptor.stat-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline48(arg0, arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  if ((arg1 & 4294967294) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags3 = {
    symlinkFollow: Boolean(arg1 & 1),
  };
  var ptr4 = arg2;
  var len4 = arg3;
  var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
  let variant5;
  switch (arg4) {
    case 0: {
      variant5= {
        tag: 'no-change',
      };
      break;
    }
    case 1: {
      variant5= {
        tag: 'now',
      };
      break;
    }
    case 2: {
      variant5= {
        tag: 'timestamp',
        val: {
          seconds: BigInt.asUintN(64, arg5),
          nanoseconds: arg6 >>> 0,
        }
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for NewTimestamp');
    }
  }
  let variant6;
  switch (arg7) {
    case 0: {
      variant6= {
        tag: 'no-change',
      };
      break;
    }
    case 1: {
      variant6= {
        tag: 'now',
      };
      break;
    }
    case 2: {
      variant6= {
        tag: 'timestamp',
        val: {
          seconds: BigInt.asUintN(64, arg8),
          nanoseconds: arg9 >>> 0,
        }
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for NewTimestamp');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-times-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.set-times-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.setTimesAt(flags3, result4, variant5, variant6)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-times-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant8 = ret;
  switch (variant8.tag) {
    case 'ok': {
      const e = variant8.val;
      dataView(memory0).setInt8(arg10 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant8.val;
      dataView(memory0).setInt8(arg10 + 0, 1, true);
      var val7 = e;
      let enum7;
      switch (val7) {
        case 'access': {
          enum7 = 0;
          break;
        }
        case 'would-block': {
          enum7 = 1;
          break;
        }
        case 'already': {
          enum7 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum7 = 3;
          break;
        }
        case 'busy': {
          enum7 = 4;
          break;
        }
        case 'deadlock': {
          enum7 = 5;
          break;
        }
        case 'quota': {
          enum7 = 6;
          break;
        }
        case 'exist': {
          enum7 = 7;
          break;
        }
        case 'file-too-large': {
          enum7 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum7 = 9;
          break;
        }
        case 'in-progress': {
          enum7 = 10;
          break;
        }
        case 'interrupted': {
          enum7 = 11;
          break;
        }
        case 'invalid': {
          enum7 = 12;
          break;
        }
        case 'io': {
          enum7 = 13;
          break;
        }
        case 'is-directory': {
          enum7 = 14;
          break;
        }
        case 'loop': {
          enum7 = 15;
          break;
        }
        case 'too-many-links': {
          enum7 = 16;
          break;
        }
        case 'message-size': {
          enum7 = 17;
          break;
        }
        case 'name-too-long': {
          enum7 = 18;
          break;
        }
        case 'no-device': {
          enum7 = 19;
          break;
        }
        case 'no-entry': {
          enum7 = 20;
          break;
        }
        case 'no-lock': {
          enum7 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum7 = 22;
          break;
        }
        case 'insufficient-space': {
          enum7 = 23;
          break;
        }
        case 'not-directory': {
          enum7 = 24;
          break;
        }
        case 'not-empty': {
          enum7 = 25;
          break;
        }
        case 'not-recoverable': {
          enum7 = 26;
          break;
        }
        case 'unsupported': {
          enum7 = 27;
          break;
        }
        case 'no-tty': {
          enum7 = 28;
          break;
        }
        case 'no-such-device': {
          enum7 = 29;
          break;
        }
        case 'overflow': {
          enum7 = 30;
          break;
        }
        case 'not-permitted': {
          enum7 = 31;
          break;
        }
        case 'pipe': {
          enum7 = 32;
          break;
        }
        case 'read-only': {
          enum7 = 33;
          break;
        }
        case 'invalid-seek': {
          enum7 = 34;
          break;
        }
        case 'text-file-busy': {
          enum7 = 35;
          break;
        }
        case 'cross-device': {
          enum7 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val7}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg10 + 1, enum7, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.set-times-at"][Instruction::Return]', {
    funcName: '[method]descriptor.set-times-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline49(arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  if ((arg1 & 4294967294) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags3 = {
    symlinkFollow: Boolean(arg1 & 1),
  };
  var ptr4 = arg2;
  var len4 = arg3;
  var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
  if ((arg4 & 4294967280) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags5 = {
    create: Boolean(arg4 & 1),
    directory: Boolean(arg4 & 2),
    exclusive: Boolean(arg4 & 4),
    truncate: Boolean(arg4 & 8),
  };
  if ((arg5 & 4294967232) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags6 = {
    read: Boolean(arg5 & 1),
    write: Boolean(arg5 & 2),
    fileIntegritySync: Boolean(arg5 & 4),
    dataIntegritySync: Boolean(arg5 & 8),
    requestedWriteSync: Boolean(arg5 & 16),
    mutateDirectory: Boolean(arg5 & 32),
  };
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.open-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.open-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.openAt(flags3, result4, flags5, flags6)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.open-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant9 = ret;
  switch (variant9.tag) {
    case 'ok': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg6 + 0, 0, true);
      if (!(e instanceof Descriptor)) {
        throw new TypeError('Resource error: Not a valid "Descriptor" resource.');
      }
      var handle7 = e[symbolRscHandle];
      if (!handle7) {
        const rep = e[symbolRscRep] || ++captureCnt6;
        captureTable6.set(rep, e);
        handle7 = rscTableCreateOwn(handleTable6, rep);
      }
      dataView(memory0).setInt32(arg6 + 4, handle7, true);
      break;
    }
    case 'err': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg6 + 0, 1, true);
      var val8 = e;
      let enum8;
      switch (val8) {
        case 'access': {
          enum8 = 0;
          break;
        }
        case 'would-block': {
          enum8 = 1;
          break;
        }
        case 'already': {
          enum8 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum8 = 3;
          break;
        }
        case 'busy': {
          enum8 = 4;
          break;
        }
        case 'deadlock': {
          enum8 = 5;
          break;
        }
        case 'quota': {
          enum8 = 6;
          break;
        }
        case 'exist': {
          enum8 = 7;
          break;
        }
        case 'file-too-large': {
          enum8 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum8 = 9;
          break;
        }
        case 'in-progress': {
          enum8 = 10;
          break;
        }
        case 'interrupted': {
          enum8 = 11;
          break;
        }
        case 'invalid': {
          enum8 = 12;
          break;
        }
        case 'io': {
          enum8 = 13;
          break;
        }
        case 'is-directory': {
          enum8 = 14;
          break;
        }
        case 'loop': {
          enum8 = 15;
          break;
        }
        case 'too-many-links': {
          enum8 = 16;
          break;
        }
        case 'message-size': {
          enum8 = 17;
          break;
        }
        case 'name-too-long': {
          enum8 = 18;
          break;
        }
        case 'no-device': {
          enum8 = 19;
          break;
        }
        case 'no-entry': {
          enum8 = 20;
          break;
        }
        case 'no-lock': {
          enum8 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum8 = 22;
          break;
        }
        case 'insufficient-space': {
          enum8 = 23;
          break;
        }
        case 'not-directory': {
          enum8 = 24;
          break;
        }
        case 'not-empty': {
          enum8 = 25;
          break;
        }
        case 'not-recoverable': {
          enum8 = 26;
          break;
        }
        case 'unsupported': {
          enum8 = 27;
          break;
        }
        case 'no-tty': {
          enum8 = 28;
          break;
        }
        case 'no-such-device': {
          enum8 = 29;
          break;
        }
        case 'overflow': {
          enum8 = 30;
          break;
        }
        case 'not-permitted': {
          enum8 = 31;
          break;
        }
        case 'pipe': {
          enum8 = 32;
          break;
        }
        case 'read-only': {
          enum8 = 33;
          break;
        }
        case 'invalid-seek': {
          enum8 = 34;
          break;
        }
        case 'text-file-busy': {
          enum8 = 35;
          break;
        }
        case 'cross-device': {
          enum8 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val8}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg6 + 4, enum8, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.open-at"][Instruction::Return]', {
    funcName: '[method]descriptor.open-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline50(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.readlink-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.readlink-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.readlinkAt(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.readlink-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      var ptr4 = utf8Encode(e, realloc0, memory0);
      var len4 = utf8EncodedLen;
      dataView(memory0).setUint32(arg3 + 8, len4, true);
      dataView(memory0).setUint32(arg3 + 4, ptr4, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var val5 = e;
      let enum5;
      switch (val5) {
        case 'access': {
          enum5 = 0;
          break;
        }
        case 'would-block': {
          enum5 = 1;
          break;
        }
        case 'already': {
          enum5 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum5 = 3;
          break;
        }
        case 'busy': {
          enum5 = 4;
          break;
        }
        case 'deadlock': {
          enum5 = 5;
          break;
        }
        case 'quota': {
          enum5 = 6;
          break;
        }
        case 'exist': {
          enum5 = 7;
          break;
        }
        case 'file-too-large': {
          enum5 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum5 = 9;
          break;
        }
        case 'in-progress': {
          enum5 = 10;
          break;
        }
        case 'interrupted': {
          enum5 = 11;
          break;
        }
        case 'invalid': {
          enum5 = 12;
          break;
        }
        case 'io': {
          enum5 = 13;
          break;
        }
        case 'is-directory': {
          enum5 = 14;
          break;
        }
        case 'loop': {
          enum5 = 15;
          break;
        }
        case 'too-many-links': {
          enum5 = 16;
          break;
        }
        case 'message-size': {
          enum5 = 17;
          break;
        }
        case 'name-too-long': {
          enum5 = 18;
          break;
        }
        case 'no-device': {
          enum5 = 19;
          break;
        }
        case 'no-entry': {
          enum5 = 20;
          break;
        }
        case 'no-lock': {
          enum5 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum5 = 22;
          break;
        }
        case 'insufficient-space': {
          enum5 = 23;
          break;
        }
        case 'not-directory': {
          enum5 = 24;
          break;
        }
        case 'not-empty': {
          enum5 = 25;
          break;
        }
        case 'not-recoverable': {
          enum5 = 26;
          break;
        }
        case 'unsupported': {
          enum5 = 27;
          break;
        }
        case 'no-tty': {
          enum5 = 28;
          break;
        }
        case 'no-such-device': {
          enum5 = 29;
          break;
        }
        case 'overflow': {
          enum5 = 30;
          break;
        }
        case 'not-permitted': {
          enum5 = 31;
          break;
        }
        case 'pipe': {
          enum5 = 32;
          break;
        }
        case 'read-only': {
          enum5 = 33;
          break;
        }
        case 'invalid-seek': {
          enum5 = 34;
          break;
        }
        case 'text-file-busy': {
          enum5 = 35;
          break;
        }
        case 'cross-device': {
          enum5 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val5}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg3 + 4, enum5, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.readlink-at"][Instruction::Return]', {
    funcName: '[method]descriptor.readlink-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline51(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.remove-directory-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.remove-directory-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.removeDirectoryAt(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.remove-directory-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg3 + 1, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.remove-directory-at"][Instruction::Return]', {
    funcName: '[method]descriptor.remove-directory-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline52(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.unlink-file-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.unlink-file-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.unlinkFileAt(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.unlink-file-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg3 + 1, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.unlink-file-at"][Instruction::Return]', {
    funcName: '[method]descriptor.unlink-file-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline53(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.metadata-hash');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.metadataHash()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var {lower: v3_0, upper: v3_1 } = e;
      dataView(memory0).setBigInt64(arg1 + 8, toUint64(v3_0), true);
      dataView(memory0).setBigInt64(arg1 + 16, toUint64(v3_1), true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var val4 = e;
      let enum4;
      switch (val4) {
        case 'access': {
          enum4 = 0;
          break;
        }
        case 'would-block': {
          enum4 = 1;
          break;
        }
        case 'already': {
          enum4 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum4 = 3;
          break;
        }
        case 'busy': {
          enum4 = 4;
          break;
        }
        case 'deadlock': {
          enum4 = 5;
          break;
        }
        case 'quota': {
          enum4 = 6;
          break;
        }
        case 'exist': {
          enum4 = 7;
          break;
        }
        case 'file-too-large': {
          enum4 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum4 = 9;
          break;
        }
        case 'in-progress': {
          enum4 = 10;
          break;
        }
        case 'interrupted': {
          enum4 = 11;
          break;
        }
        case 'invalid': {
          enum4 = 12;
          break;
        }
        case 'io': {
          enum4 = 13;
          break;
        }
        case 'is-directory': {
          enum4 = 14;
          break;
        }
        case 'loop': {
          enum4 = 15;
          break;
        }
        case 'too-many-links': {
          enum4 = 16;
          break;
        }
        case 'message-size': {
          enum4 = 17;
          break;
        }
        case 'name-too-long': {
          enum4 = 18;
          break;
        }
        case 'no-device': {
          enum4 = 19;
          break;
        }
        case 'no-entry': {
          enum4 = 20;
          break;
        }
        case 'no-lock': {
          enum4 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum4 = 22;
          break;
        }
        case 'insufficient-space': {
          enum4 = 23;
          break;
        }
        case 'not-directory': {
          enum4 = 24;
          break;
        }
        case 'not-empty': {
          enum4 = 25;
          break;
        }
        case 'not-recoverable': {
          enum4 = 26;
          break;
        }
        case 'unsupported': {
          enum4 = 27;
          break;
        }
        case 'no-tty': {
          enum4 = 28;
          break;
        }
        case 'no-such-device': {
          enum4 = 29;
          break;
        }
        case 'overflow': {
          enum4 = 30;
          break;
        }
        case 'not-permitted': {
          enum4 = 31;
          break;
        }
        case 'pipe': {
          enum4 = 32;
          break;
        }
        case 'read-only': {
          enum4 = 33;
          break;
        }
        case 'invalid-seek': {
          enum4 = 34;
          break;
        }
        case 'text-file-busy': {
          enum4 = 35;
          break;
        }
        case 'cross-device': {
          enum4 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val4}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg1 + 8, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash"][Instruction::Return]', {
    funcName: '[method]descriptor.metadata-hash',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline54(arg0, arg1, arg2, arg3, arg4) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable6.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  if ((arg1 & 4294967294) !== 0) {
    throw new TypeError('flags have extraneous bits set');
  }
  var flags3 = {
    symlinkFollow: Boolean(arg1 & 1),
  };
  var ptr4 = arg2;
  var len4 = arg3;
  var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash-at"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]descriptor.metadata-hash-at');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.metadataHashAt(flags3, result4)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash-at"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(0);
  var variant7 = ret;
  switch (variant7.tag) {
    case 'ok': {
      const e = variant7.val;
      dataView(memory0).setInt8(arg4 + 0, 0, true);
      var {lower: v5_0, upper: v5_1 } = e;
      dataView(memory0).setBigInt64(arg4 + 8, toUint64(v5_0), true);
      dataView(memory0).setBigInt64(arg4 + 16, toUint64(v5_1), true);
      break;
    }
    case 'err': {
      const e = variant7.val;
      dataView(memory0).setInt8(arg4 + 0, 1, true);
      var val6 = e;
      let enum6;
      switch (val6) {
        case 'access': {
          enum6 = 0;
          break;
        }
        case 'would-block': {
          enum6 = 1;
          break;
        }
        case 'already': {
          enum6 = 2;
          break;
        }
        case 'bad-descriptor': {
          enum6 = 3;
          break;
        }
        case 'busy': {
          enum6 = 4;
          break;
        }
        case 'deadlock': {
          enum6 = 5;
          break;
        }
        case 'quota': {
          enum6 = 6;
          break;
        }
        case 'exist': {
          enum6 = 7;
          break;
        }
        case 'file-too-large': {
          enum6 = 8;
          break;
        }
        case 'illegal-byte-sequence': {
          enum6 = 9;
          break;
        }
        case 'in-progress': {
          enum6 = 10;
          break;
        }
        case 'interrupted': {
          enum6 = 11;
          break;
        }
        case 'invalid': {
          enum6 = 12;
          break;
        }
        case 'io': {
          enum6 = 13;
          break;
        }
        case 'is-directory': {
          enum6 = 14;
          break;
        }
        case 'loop': {
          enum6 = 15;
          break;
        }
        case 'too-many-links': {
          enum6 = 16;
          break;
        }
        case 'message-size': {
          enum6 = 17;
          break;
        }
        case 'name-too-long': {
          enum6 = 18;
          break;
        }
        case 'no-device': {
          enum6 = 19;
          break;
        }
        case 'no-entry': {
          enum6 = 20;
          break;
        }
        case 'no-lock': {
          enum6 = 21;
          break;
        }
        case 'insufficient-memory': {
          enum6 = 22;
          break;
        }
        case 'insufficient-space': {
          enum6 = 23;
          break;
        }
        case 'not-directory': {
          enum6 = 24;
          break;
        }
        case 'not-empty': {
          enum6 = 25;
          break;
        }
        case 'not-recoverable': {
          enum6 = 26;
          break;
        }
        case 'unsupported': {
          enum6 = 27;
          break;
        }
        case 'no-tty': {
          enum6 = 28;
          break;
        }
        case 'no-such-device': {
          enum6 = 29;
          break;
        }
        case 'overflow': {
          enum6 = 30;
          break;
        }
        case 'not-permitted': {
          enum6 = 31;
          break;
        }
        case 'pipe': {
          enum6 = 32;
          break;
        }
        case 'read-only': {
          enum6 = 33;
          break;
        }
        case 'invalid-seek': {
          enum6 = 34;
          break;
        }
        case 'text-file-busy': {
          enum6 = 35;
          break;
        }
        case 'cross-device': {
          enum6 = 36;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val6}" is not one of the cases of error-code`);
        }
      }
      dataView(memory0).setInt8(arg4 + 8, enum6, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.6", function="[method]descriptor.metadata-hash-at"][Instruction::Return]', {
    funcName: '[method]descriptor.metadata-hash-at',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline55(arg0) {
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-environment"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-environment');
  const ret = getEnvironment();
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-environment"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc0(0, 0, 4, len3 * 16);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 16;var [tuple0_0, tuple0_1] = e;
    var ptr1 = utf8Encode(tuple0_0, realloc0, memory0);
    var len1 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 4, len1, true);
    dataView(memory0).setUint32(base + 0, ptr1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc0, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 12, len2, true);
    dataView(memory0).setUint32(base + 8, ptr2, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:cli/environment@0.2.6", function="get-environment"][Instruction::Return]', {
    funcName: 'get-environment',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable4 = [T_FLAG, 0];
const captureTable4= new Map();
let captureCnt4 = 0;
handleTables[4] = handleTable4;

function trampoline56(arg0) {
  _debugLog('[iface="wasi:cli/terminal-stdin@0.2.6", function="get-terminal-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stdin');
  const ret = getTerminalStdin();
  _debugLog('[iface="wasi:cli/terminal-stdin@0.2.6", function="get-terminal-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant1 = ret;
  if (variant1 === null || variant1=== undefined) {
    dataView(memory0).setInt8(arg0 + 0, 0, true);
  } else {
    const e = variant1;
    dataView(memory0).setInt8(arg0 + 0, 1, true);
    if (!(e instanceof TerminalInput)) {
      throw new TypeError('Resource error: Not a valid "TerminalInput" resource.');
    }
    var handle0 = e[symbolRscHandle];
    if (!handle0) {
      const rep = e[symbolRscRep] || ++captureCnt4;
      captureTable4.set(rep, e);
      handle0 = rscTableCreateOwn(handleTable4, rep);
    }
    dataView(memory0).setInt32(arg0 + 4, handle0, true);
  }
  _debugLog('[iface="wasi:cli/terminal-stdin@0.2.6", function="get-terminal-stdin"][Instruction::Return]', {
    funcName: 'get-terminal-stdin',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable5 = [T_FLAG, 0];
const captureTable5= new Map();
let captureCnt5 = 0;
handleTables[5] = handleTable5;

function trampoline57(arg0) {
  _debugLog('[iface="wasi:cli/terminal-stdout@0.2.6", function="get-terminal-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stdout');
  const ret = getTerminalStdout();
  _debugLog('[iface="wasi:cli/terminal-stdout@0.2.6", function="get-terminal-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant1 = ret;
  if (variant1 === null || variant1=== undefined) {
    dataView(memory0).setInt8(arg0 + 0, 0, true);
  } else {
    const e = variant1;
    dataView(memory0).setInt8(arg0 + 0, 1, true);
    if (!(e instanceof TerminalOutput)) {
      throw new TypeError('Resource error: Not a valid "TerminalOutput" resource.');
    }
    var handle0 = e[symbolRscHandle];
    if (!handle0) {
      const rep = e[symbolRscRep] || ++captureCnt5;
      captureTable5.set(rep, e);
      handle0 = rscTableCreateOwn(handleTable5, rep);
    }
    dataView(memory0).setInt32(arg0 + 4, handle0, true);
  }
  _debugLog('[iface="wasi:cli/terminal-stdout@0.2.6", function="get-terminal-stdout"][Instruction::Return]', {
    funcName: 'get-terminal-stdout',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline58(arg0) {
  _debugLog('[iface="wasi:cli/terminal-stderr@0.2.6", function="get-terminal-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stderr');
  const ret = getTerminalStderr();
  _debugLog('[iface="wasi:cli/terminal-stderr@0.2.6", function="get-terminal-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var variant1 = ret;
  if (variant1 === null || variant1=== undefined) {
    dataView(memory0).setInt8(arg0 + 0, 0, true);
  } else {
    const e = variant1;
    dataView(memory0).setInt8(arg0 + 0, 1, true);
    if (!(e instanceof TerminalOutput)) {
      throw new TypeError('Resource error: Not a valid "TerminalOutput" resource.');
    }
    var handle0 = e[symbolRscHandle];
    if (!handle0) {
      const rep = e[symbolRscRep] || ++captureCnt5;
      captureTable5.set(rep, e);
      handle0 = rscTableCreateOwn(handleTable5, rep);
    }
    dataView(memory0).setInt32(arg0 + 4, handle0, true);
  }
  _debugLog('[iface="wasi:cli/terminal-stderr@0.2.6", function="get-terminal-stderr"][Instruction::Return]', {
    funcName: 'get-terminal-stderr',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline59(arg0) {
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.6", function="now"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'now');
  const ret = now();
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.6", function="now"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var {seconds: v0_0, nanoseconds: v0_1 } = ret;
  dataView(memory0).setBigInt64(arg0 + 0, toUint64(v0_0), true);
  dataView(memory0).setInt32(arg0 + 8, toUint32(v0_1), true);
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.6", function="now"][Instruction::Return]', {
    funcName: 'now',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline60(arg0) {
  _debugLog('[iface="wasi:filesystem/preopens@0.2.6", function="get-directories"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-directories');
  const ret = getDirectories();
  _debugLog('[iface="wasi:filesystem/preopens@0.2.6", function="get-directories"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(0);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc0(0, 0, 4, len3 * 12);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 12;var [tuple0_0, tuple0_1] = e;
    if (!(tuple0_0 instanceof Descriptor)) {
      throw new TypeError('Resource error: Not a valid "Descriptor" resource.');
    }
    var handle1 = tuple0_0[symbolRscHandle];
    if (!handle1) {
      const rep = tuple0_0[symbolRscRep] || ++captureCnt6;
      captureTable6.set(rep, tuple0_0);
      handle1 = rscTableCreateOwn(handleTable6, rep);
    }
    dataView(memory0).setInt32(base + 0, handle1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc0, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 8, len2, true);
    dataView(memory0).setUint32(base + 4, ptr2, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:filesystem/preopens@0.2.6", function="get-directories"][Instruction::Return]', {
    funcName: 'get-directories',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

let exports2;
function trampoline1(handle) {
  const handleEntry = rscTableRemove(handleTable0, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable0.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable0.delete(handleEntry.rep);
    } else if (Error$1[symbolCabiDispose]) {
      Error$1[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline2(handle) {
  const handleEntry = rscTableRemove(handleTable1, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable1.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable1.delete(handleEntry.rep);
    } else if (Pollable[symbolCabiDispose]) {
      Pollable[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline3(handle) {
  const handleEntry = rscTableRemove(handleTable2, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable2.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable2.delete(handleEntry.rep);
    } else if (InputStream[symbolCabiDispose]) {
      InputStream[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline4(handle) {
  const handleEntry = rscTableRemove(handleTable3, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable3.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable3.delete(handleEntry.rep);
    } else if (OutputStream[symbolCabiDispose]) {
      OutputStream[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline5(handle) {
  const handleEntry = rscTableRemove(handleTable4, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable4.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable4.delete(handleEntry.rep);
    } else if (TerminalInput[symbolCabiDispose]) {
      TerminalInput[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline6(handle) {
  const handleEntry = rscTableRemove(handleTable5, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable5.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable5.delete(handleEntry.rep);
    } else if (TerminalOutput[symbolCabiDispose]) {
      TerminalOutput[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline7(handle) {
  const handleEntry = rscTableRemove(handleTable6, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable6.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable6.delete(handleEntry.rep);
    } else if (Descriptor[symbolCabiDispose]) {
      Descriptor[symbolCabiDispose](handleEntry.rep);
    }
  }
}
let run026Run;

function run() {
  _debugLog('[iface="wasi:cli/run@0.2.6", function="run"][Instruction::CallWasm] enter', {
    funcName: 'run',
    paramCount: 0,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(0, false, 'run026Run');
  const ret = run026Run();
  endCurrentTask(0);
  let variant0;
  switch (ret) {
    case 0: {
      variant0= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      variant0= {
        tag: 'err',
        val: undefined
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="wasi:cli/run@0.2.6", function="run"][Instruction::Return]', {
    funcName: 'run',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  const retCopy = variant0;
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
}

const $init = (() => {
  let gen = (function* _initGenerator () {
    const module0 = fetchCompile(new URL('./sqlink.core.wasm', import.meta.url));
    const module1 = base64Compile('AGFzbQEAAAABmQESYAV/f35+fwBgAn9/AX9gCH9/f39/f39+AGACf38AYA9/f39/f39/f39/f39/f38Bf2AHf39+f39/fwF/YAZ/f35/f38AYAd/f35+f39/AGADf39/AGAFf39/f38AYAF/AGACf38AYAN/fn8AYAJ/fwBgBH9/f38AYAV/f39/fwBgC39/f39/fn9/fn9/AGAHf39/f39/fwADLSwAAQIDBAUGBwgICQoLCgsLCwoMDQ4NDAwNDQwNDg0PEBEODg4NDwoKCgoKCgQFAXABLCwH3gEtATAAAAExAAEBMgACATMAAwE0AAQBNQAFATYABgE3AAcBOAAIATkACQIxMAAKAjExAAsCMTIADAIxMwANAjE0AA4CMTUADwIxNgAQAjE3ABECMTgAEgIxOQATAjIwABQCMjEAFQIyMgAWAjIzABcCMjQAGAIyNQAZAjI2ABoCMjcAGwIyOAAcAjI5AB0CMzAAHgIzMQAfAjMyACACMzMAIQIzNAAiAjM1ACMCMzYAJAIzNwAlAjM4ACYCMzkAJwI0MAAoAjQxACkCNDIAKgI0MwArCCRpbXBvcnRzAQAKlQUsEQAgACABIAIgAyAEQQARAAALCwAgACABQQERAQALFwAgACABIAIgAyAEIAUgBiAHQQIRAgALCwAgACABQQMRAwALJQAgACABIAIgAyAEIAUgBiAHIAggCSAKIAsgDCANIA5BBBEEAAsVACAAIAEgAiADIAQgBSAGQQURBQALEwAgACABIAIgAyAEIAVBBhEGAAsVACAAIAEgAiADIAQgBSAGQQcRBwALDQAgACABIAJBCBEIAAsNACAAIAEgAkEJEQgACxEAIAAgASACIAMgBEEKEQkACwkAIABBCxEKAAsLACAAIAFBDBELAAsJACAAQQ0RCgALCwAgACABQQ4RCwALCwAgACABQQ8RCwALCwAgACABQRARCwALCQAgAEEREQoACw0AIAAgASACQRIRDAALCwAgACABQRMRDQALDwAgACABIAIgA0EUEQ4ACwsAIAAgAUEVEQ0ACw0AIAAgASACQRYRDAALDQAgACABIAJBFxEMAAsLACAAIAFBGBENAAsLACAAIAFBGRENAAsNACAAIAEgAkEaEQwACwsAIAAgAUEbEQ0ACw8AIAAgASACIANBHBEOAAsLACAAIAFBHRENAAsRACAAIAEgAiADIARBHhEPAAsdACAAIAEgAiADIAQgBSAGIAcgCCAJIApBHxEQAAsVACAAIAEgAiADIAQgBSAGQSAREQALDwAgACABIAIgA0EhEQ4ACw8AIAAgASACIANBIhEOAAsPACAAIAEgAiADQSMRDgALCwAgACABQSQRDQALEQAgACABIAIgAyAEQSURDwALCQAgAEEmEQoACwkAIABBJxEKAAsJACAAQSgRCgALCQAgAEEpEQoACwkAIABBKhEKAAsJACAAQSsRCgALAC8JcHJvZHVjZXJzAQxwcm9jZXNzZWQtYnkBDXdpdC1jb21wb25lbnQHMC4yNDcuMA');
    const module2 = base64Compile('AGFzbQEAAAABmQESYAV/f35+fwBgAn9/AX9gCH9/f39/f39+AGACf38AYA9/f39/f39/f39/f39/f38Bf2AHf39+f39/fwF/YAZ/f35/f38AYAd/f35+f39/AGADf39/AGAFf39/f38AYAF/AGACf38AYAN/fn8AYAJ/fwBgBH9/f38AYAV/f39/fwBgC39/f39/fn9/fn9/AGAHf39/f39/fwACjgItAAEwAAAAATEAAQABMgACAAEzAAMAATQABAABNQAFAAE2AAYAATcABwABOAAIAAE5AAgAAjEwAAkAAjExAAoAAjEyAAsAAjEzAAoAAjE0AAsAAjE1AAsAAjE2AAsAAjE3AAoAAjE4AAwAAjE5AA0AAjIwAA4AAjIxAA0AAjIyAAwAAjIzAAwAAjI0AA0AAjI1AA0AAjI2AAwAAjI3AA0AAjI4AA4AAjI5AA0AAjMwAA8AAjMxABAAAjMyABEAAjMzAA4AAjM0AA4AAjM1AA4AAjM2AA0AAjM3AA8AAjM4AAoAAjM5AAoAAjQwAAoAAjQxAAoAAjQyAAoAAjQzAAoACCRpbXBvcnRzAXABLCwJMgEAQQALLAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4fICEiIyQlJicoKSorAC8JcHJvZHVjZXJzAQxwcm9jZXNzZWQtYnkBDXdpdC1jb21wb25lbnQHMC4yNDcuMA');
    ({ exports: exports0 } = yield instantiateCore(yield module1));
    ({ exports: exports1 } = yield instantiateCore(yield module0, {
      'sqlite:wasm/dispatch@0.1.0': {
        'aggregate-finalize': exports0['0'],
        'aggregate-step': exports0['7'],
        authorize: exports0['4'],
        'collation-compare': exports0['5'],
        'on-commit': exports0['1'],
        'on-rollback': exports0['3'],
        'on-update': exports0['2'],
        'scalar-call': exports0['6'],
      },
      'sqlite:wasm/extension-loader@0.1.0': {
        'list-cache-uris': exports0['13'],
        'list-resolvers': exports0['11'],
        'load-extension': exports0['12'],
        'load-extension-from-uri': exports0['16'],
        'purge-cache': trampoline0,
        'register-resolver': exports0['14'],
        'register-wasm-provider': exports0['10'],
        'run-fiji-function': exports0['15'],
        'unload-extension': exports0['8'],
        'unregister-resolver': exports0['9'],
      },
      'wasi:cli/environment@0.2.0': {
        'get-environment': exports0['38'],
      },
      'wasi:cli/environment@0.2.4': {
        'get-arguments': exports0['17'],
      },
      'wasi:cli/exit@0.2.0': {
        exit: trampoline8,
      },
      'wasi:cli/stderr@0.2.0': {
        'get-stderr': trampoline14,
      },
      'wasi:cli/stdin@0.2.0': {
        'get-stdin': trampoline12,
      },
      'wasi:cli/stdout@0.2.0': {
        'get-stdout': trampoline13,
      },
      'wasi:cli/terminal-input@0.2.0': {
        '[resource-drop]terminal-input': trampoline5,
      },
      'wasi:cli/terminal-output@0.2.0': {
        '[resource-drop]terminal-output': trampoline6,
      },
      'wasi:cli/terminal-stderr@0.2.0': {
        'get-terminal-stderr': exports0['41'],
      },
      'wasi:cli/terminal-stdin@0.2.0': {
        'get-terminal-stdin': exports0['39'],
      },
      'wasi:cli/terminal-stdout@0.2.0': {
        'get-terminal-stdout': exports0['40'],
      },
      'wasi:clocks/monotonic-clock@0.2.0': {
        'subscribe-duration': trampoline16,
        'subscribe-instant': trampoline15,
      },
      'wasi:clocks/wall-clock@0.2.0': {
        now: exports0['42'],
      },
      'wasi:filesystem/preopens@0.2.0': {
        'get-directories': exports0['43'],
      },
      'wasi:filesystem/types@0.2.0': {
        '[method]descriptor.append-via-stream': exports0['24'],
        '[method]descriptor.create-directory-at': exports0['28'],
        '[method]descriptor.get-flags': exports0['25'],
        '[method]descriptor.metadata-hash': exports0['36'],
        '[method]descriptor.metadata-hash-at': exports0['37'],
        '[method]descriptor.open-at': exports0['32'],
        '[method]descriptor.read-via-stream': exports0['22'],
        '[method]descriptor.readlink-at': exports0['33'],
        '[method]descriptor.remove-directory-at': exports0['34'],
        '[method]descriptor.set-size': exports0['26'],
        '[method]descriptor.set-times-at': exports0['31'],
        '[method]descriptor.stat': exports0['29'],
        '[method]descriptor.stat-at': exports0['30'],
        '[method]descriptor.sync': exports0['27'],
        '[method]descriptor.unlink-file-at': exports0['35'],
        '[method]descriptor.write-via-stream': exports0['23'],
        '[resource-drop]descriptor': trampoline7,
      },
      'wasi:io/error@0.2.0': {
        '[resource-drop]error': trampoline1,
      },
      'wasi:io/poll@0.2.0': {
        '[method]pollable.block': trampoline9,
        '[resource-drop]pollable': trampoline2,
      },
      'wasi:io/streams@0.2.0': {
        '[method]input-stream.blocking-read': exports0['18'],
        '[method]input-stream.subscribe': trampoline10,
        '[method]output-stream.blocking-flush': exports0['21'],
        '[method]output-stream.check-write': exports0['19'],
        '[method]output-stream.subscribe': trampoline11,
        '[method]output-stream.write': exports0['20'],
        '[resource-drop]input-stream': trampoline3,
        '[resource-drop]output-stream': trampoline4,
      },
    }));
    memory0 = exports1.memory;
    realloc0 = exports1.cabi_realloc;
    ({ exports: exports2 } = yield instantiateCore(yield module2, {
      '': {
        $imports: exports0.$imports,
        '0': trampoline17,
        '1': trampoline18,
        '10': trampoline27,
        '11': trampoline28,
        '12': trampoline29,
        '13': trampoline30,
        '14': trampoline31,
        '15': trampoline32,
        '16': trampoline33,
        '17': trampoline34,
        '18': trampoline35,
        '19': trampoline36,
        '2': trampoline19,
        '20': trampoline37,
        '21': trampoline38,
        '22': trampoline39,
        '23': trampoline40,
        '24': trampoline41,
        '25': trampoline42,
        '26': trampoline43,
        '27': trampoline44,
        '28': trampoline45,
        '29': trampoline46,
        '3': trampoline20,
        '30': trampoline47,
        '31': trampoline48,
        '32': trampoline49,
        '33': trampoline50,
        '34': trampoline51,
        '35': trampoline52,
        '36': trampoline53,
        '37': trampoline54,
        '38': trampoline55,
        '39': trampoline56,
        '4': trampoline21,
        '40': trampoline57,
        '41': trampoline58,
        '42': trampoline59,
        '43': trampoline60,
        '5': trampoline22,
        '6': trampoline23,
        '7': trampoline24,
        '8': trampoline25,
        '9': trampoline26,
      },
    }));
    run026Run = exports1['wasi:cli/run@0.2.6#run'];
  })();
  let promise, resolve, reject;
  function runNext (value) {
    try {
      let done;
      do {
        ({ value, done } = gen.next(value));
      } while (!(value instanceof Promise) && !done);
      if (done) {
        if (resolve) resolve(value);
        else return value;
      }
      if (!promise) promise = new Promise((_resolve, _reject) => (resolve = _resolve, reject = _reject));
      value.then(runNext, reject);
    }
    catch (e) {
      if (reject) reject(e);
      else throw e;
    }
  }
  const maybeSyncReturn = runNext(null);
  return promise || maybeSyncReturn;
})();

await $init;
const run026 = {
  run: run,
  
};

export { run026 as run, run026 as 'wasi:cli/run@0.2.6',  }