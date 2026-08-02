import { Socket } from '../host-impl/websocket.js';
import { environment, exit as exit$1, stderr, stdin, stdout } from '@bytecodealliance/preview2-shim/cli';
import { monotonicClock, wallClock } from '@bytecodealliance/preview2-shim/clocks';
import { preopens, types } from '@bytecodealliance/preview2-shim/filesystem';
import { error, poll as poll$1, streams } from '@bytecodealliance/preview2-shim/io';
import { random } from '@bytecodealliance/preview2-shim/random';
const { getEnvironment } = environment;
const { exit } = exit$1;
const { getStderr } = stderr;
const { getStdin } = stdin;
const { getStdout } = stdout;
const { now,
  subscribeDuration,
  subscribeInstant } = monotonicClock;
const { now: now$1 } = wallClock;
const { getDirectories } = preopens;
const { Descriptor,
  filesystemErrorCode } = types;
const { Error: Error$1 } = error;
const { Pollable,
  poll } = poll$1;
const { InputStream,
  OutputStream } = streams;
const { getRandomBytes } = random;

const emptyFunc = () => {};

let dv = new DataView(new ArrayBuffer());
const dataView = mem => dv.buffer === mem.buffer ? dv : dv = new DataView(mem.buffer);

const toUint64 = val => BigInt.asUintN(64, BigInt(val));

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

function rscTableCreateBorrow (table, rep) {
  const free = table[0] & ~T_FLAG;
  if (free === 0) {
    table.push(scopeId);
    table.push(rep);
    return (table.length >> 1) - 1;
  }
  table[0] = table[free];
  table[free << 1] = scopeId;
  table[(free << 1) + 1] = rep;
  return free;
}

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
let resourceCallBorrows = [];
function resourceTransferBorrow(handle, fromTid, toTid) {
  const fromTable = handleTables[fromTid];
  const fromHandle = fromTable[(handle << 1) + 1];
  const isOwn = (fromHandle & T_FLAG) !== 0;
  const rep = isOwn ? fromHandle & ~T_FLAG : rscTableRemove(fromTable, fromHandle).rep;
  if (definedResourceTables[toTid]) return rep;
  const toTable = handleTables[toTid] || (handleTables[toTid] = [T_FLAG, 0]);
  const newHandle = rscTableCreateBorrow(toTable, rep);
  resourceCallBorrows.push({ rid: toTid, handle: newHandle });
  return newHandle;
}

function resourceTransferOwn(handle, fromTid, toTid) {
  const { rep } = rscTableRemove(handleTables[fromTid], handle);
  const toTable = handleTables[toTid] || (handleTables[toTid] = [T_FLAG, 0]);
  return rscTableCreateOwn(toTable, rep);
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

let scopeId = 0;

const handleTables = [];

function finalizationRegistryCreate (unregister) {
  if (typeof FinalizationRegistry === 'undefined') {
    return { unregister () {} };
  }
  return new FinalizationRegistry(unregister);
}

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

function throwInvalidBool() {
  throw new TypeError('invalid variant discriminant for bool');
}

const hasOwnProperty = Object.prototype.hasOwnProperty;

const instantiateCore = WebAssembly.instantiate;

const definedResourceTables = [,,,,,,,true,,,,,true,];

let exports0;
let exports1;
const handleTable9 = [T_FLAG, 0];
const captureTable3= new Map();
let captureCnt3 = 0;
handleTables[9] = handleTable9;

function trampoline7() {
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'get-stderr');
  const ret = getStderr();
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable9, rep);
  }
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"][Instruction::Return]', {
    funcName: 'get-stderr',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}

const handleTable10 = [T_FLAG, 0];
const captureTable2= new Map();
let captureCnt2 = 0;
handleTables[10] = handleTable10;

function trampoline8() {
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'get-stdin');
  const ret = getStdin();
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  if (!(ret instanceof InputStream)) {
    throw new TypeError('Resource error: Not a valid "InputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt2;
    captureTable2.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable10, rep);
  }
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"][Instruction::Return]', {
    funcName: 'get-stdin',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline9() {
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'get-stdout');
  const ret = getStdout();
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable9, rep);
  }
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"][Instruction::Return]', {
    funcName: 'get-stdout',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline10(arg0) {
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
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'exit');
  exit(variant0);
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"][Instruction::Return]', {
    funcName: 'exit',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

let exports2;
let memory0;
let realloc0;
let realloc1;
const handleTable6 = [T_FLAG, 0];
const captureTable5= new Map();
let captureCnt5 = 0;
handleTables[6] = handleTable6;

function trampoline11(arg0, arg1, arg2) {
  var ptr0 = arg0;
  var len0 = arg1;
  var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[static]socket.connect"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[static]socket.connect');
  let ret;
  try {
    ret = { tag: 'ok', val: Socket.connect(result0)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[static]socket.connect"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg2 + 0, 0, true);
      if (!(e instanceof Socket)) {
        throw new TypeError('Resource error: Not a valid "Socket" resource.');
      }
      var handle1 = e[symbolRscHandle];
      if (!handle1) {
        const rep = e[symbolRscRep] || ++captureCnt5;
        captureTable5.set(rep, e);
        handle1 = rscTableCreateOwn(handleTable6, rep);
      }
      dataView(memory0).setInt32(arg2 + 4, handle1, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory0).setInt8(arg2 + 0, 1, true);
      var variant5 = e;
      switch (variant5.tag) {
        case 'closed': {
          dataView(memory0).setInt8(arg2 + 4, 0, true);
          break;
        }
        case 'io': {
          const e = variant5.val;
          dataView(memory0).setInt8(arg2 + 4, 1, true);
          var ptr2 = utf8Encode(e, realloc0, memory0);
          var len2 = utf8EncodedLen;
          dataView(memory0).setUint32(arg2 + 12, len2, true);
          dataView(memory0).setUint32(arg2 + 8, ptr2, true);
          break;
        }
        case 'invalid-state': {
          const e = variant5.val;
          dataView(memory0).setInt8(arg2 + 4, 2, true);
          var ptr3 = utf8Encode(e, realloc0, memory0);
          var len3 = utf8EncodedLen;
          dataView(memory0).setUint32(arg2 + 12, len3, true);
          dataView(memory0).setUint32(arg2 + 8, ptr3, true);
          break;
        }
        case 'other': {
          const e = variant5.val;
          dataView(memory0).setInt8(arg2 + 4, 3, true);
          var ptr4 = utf8Encode(e, realloc0, memory0);
          var len4 = utf8EncodedLen;
          dataView(memory0).setUint32(arg2 + 12, len4, true);
          dataView(memory0).setUint32(arg2 + 8, ptr4, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant5.tag)}\` (received \`${variant5}\`) specified for \`WsError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[static]socket.connect"][Instruction::Return]', {
    funcName: '[static]socket.connect',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline12(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable5.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Socket.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.close"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]socket.close');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.close()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.close"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
  var variant7 = ret;
  switch (variant7.tag) {
    case 'ok': {
      const e = variant7.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant7.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var variant6 = e;
      switch (variant6.tag) {
        case 'closed': {
          dataView(memory0).setInt8(arg1 + 4, 0, true);
          break;
        }
        case 'io': {
          const e = variant6.val;
          dataView(memory0).setInt8(arg1 + 4, 1, true);
          var ptr3 = utf8Encode(e, realloc0, memory0);
          var len3 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len3, true);
          dataView(memory0).setUint32(arg1 + 8, ptr3, true);
          break;
        }
        case 'invalid-state': {
          const e = variant6.val;
          dataView(memory0).setInt8(arg1 + 4, 2, true);
          var ptr4 = utf8Encode(e, realloc0, memory0);
          var len4 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len4, true);
          dataView(memory0).setUint32(arg1 + 8, ptr4, true);
          break;
        }
        case 'other': {
          const e = variant6.val;
          dataView(memory0).setInt8(arg1 + 4, 3, true);
          var ptr5 = utf8Encode(e, realloc0, memory0);
          var len5 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len5, true);
          dataView(memory0).setUint32(arg1 + 8, ptr5, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant6.tag)}\` (received \`${variant6}\`) specified for \`WsError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.close"][Instruction::Return]', {
    funcName: '[method]socket.close',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


const trampoline13 = new WebAssembly.Suspending(async function(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable5.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Socket.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.recv"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]socket.recv');
  let ret;
  try {
    ret = { tag: 'ok', val: await rsc0.recv()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.recv"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
  var variant9 = ret;
  switch (variant9.tag) {
    case 'ok': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var variant4 = e;
      if (variant4 === null || variant4=== undefined) {
        dataView(memory0).setInt8(arg1 + 4, 0, true);
      } else {
        const e = variant4;
        dataView(memory0).setInt8(arg1 + 4, 1, true);
        var val3 = e;
        var len3 = val3.byteLength;
        var ptr3 = realloc0(0, 0, 1, len3 * 1);
        var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
        (new Uint8Array(memory0.buffer, ptr3, len3 * 1)).set(src3);
        dataView(memory0).setUint32(arg1 + 12, len3, true);
        dataView(memory0).setUint32(arg1 + 8, ptr3, true);
      }
      break;
    }
    case 'err': {
      const e = variant9.val;
      dataView(memory0).setInt8(arg1 + 0, 1, true);
      var variant8 = e;
      switch (variant8.tag) {
        case 'closed': {
          dataView(memory0).setInt8(arg1 + 4, 0, true);
          break;
        }
        case 'io': {
          const e = variant8.val;
          dataView(memory0).setInt8(arg1 + 4, 1, true);
          var ptr5 = utf8Encode(e, realloc0, memory0);
          var len5 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len5, true);
          dataView(memory0).setUint32(arg1 + 8, ptr5, true);
          break;
        }
        case 'invalid-state': {
          const e = variant8.val;
          dataView(memory0).setInt8(arg1 + 4, 2, true);
          var ptr6 = utf8Encode(e, realloc0, memory0);
          var len6 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len6, true);
          dataView(memory0).setUint32(arg1 + 8, ptr6, true);
          break;
        }
        case 'other': {
          const e = variant8.val;
          dataView(memory0).setInt8(arg1 + 4, 3, true);
          var ptr7 = utf8Encode(e, realloc0, memory0);
          var len7 = utf8EncodedLen;
          dataView(memory0).setUint32(arg1 + 12, len7, true);
          dataView(memory0).setUint32(arg1 + 8, ptr7, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant8.tag)}\` (received \`${variant8}\`) specified for \`WsError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.recv"][Instruction::Return]', {
    funcName: '[method]socket.recv',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}
);

function trampoline14(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable6[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable5.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Socket.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = new Uint8Array(memory0.buffer.slice(ptr3, ptr3 + len3 * 1));
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.send"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]socket.send');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.send(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.send"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
  var variant8 = ret;
  switch (variant8.tag) {
    case 'ok': {
      const e = variant8.val;
      dataView(memory0).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant8.val;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var variant7 = e;
      switch (variant7.tag) {
        case 'closed': {
          dataView(memory0).setInt8(arg3 + 4, 0, true);
          break;
        }
        case 'io': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg3 + 4, 1, true);
          var ptr4 = utf8Encode(e, realloc0, memory0);
          var len4 = utf8EncodedLen;
          dataView(memory0).setUint32(arg3 + 12, len4, true);
          dataView(memory0).setUint32(arg3 + 8, ptr4, true);
          break;
        }
        case 'invalid-state': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg3 + 4, 2, true);
          var ptr5 = utf8Encode(e, realloc0, memory0);
          var len5 = utf8EncodedLen;
          dataView(memory0).setUint32(arg3 + 12, len5, true);
          dataView(memory0).setUint32(arg3 + 8, ptr5, true);
          break;
        }
        case 'other': {
          const e = variant7.val;
          dataView(memory0).setInt8(arg3 + 4, 3, true);
          var ptr6 = utf8Encode(e, realloc0, memory0);
          var len6 = utf8EncodedLen;
          dataView(memory0).setUint32(arg3 + 12, len6, true);
          dataView(memory0).setUint32(arg3 + 8, ptr6, true);
          break;
        }
        default: {
          throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant7.tag)}\` (received \`${variant7}\`) specified for \`WsError\``);
        }
      }
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="zenoh:host/websocket@0.1.0", function="[method]socket.send"][Instruction::Return]', {
    funcName: '[method]socket.send',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline15(arg0) {
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'get-environment');
  const ret = getEnvironment();
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc1(0, 0, 4, len3 * 16);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 16;var [tuple0_0, tuple0_1] = e;
    var ptr1 = utf8Encode(tuple0_0, realloc1, memory0);
    var len1 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 4, len1, true);
    dataView(memory0).setUint32(base + 0, ptr1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc1, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 12, len2, true);
    dataView(memory0).setUint32(base + 8, ptr2, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"][Instruction::Return]', {
    funcName: 'get-environment',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable11 = [T_FLAG, 0];
const captureTable0= new Map();
let captureCnt0 = 0;
handleTables[11] = handleTable11;

function trampoline16(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable11[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable0.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Error$1.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'filesystem-error-code');
  const ret = filesystemErrorCode(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
  var variant4 = ret;
  if (variant4 === null || variant4=== undefined) {
    dataView(memory0).setInt8(arg1 + 0, 0, true);
  } else {
    const e = variant4;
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
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"][Instruction::Return]', {
    funcName: 'filesystem-error-code',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable8 = [T_FLAG, 0];
const captureTable4= new Map();
let captureCnt4 = 0;
handleTables[8] = handleTable8;

function trampoline17(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable8[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]descriptor.write-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.writeViaStream(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
        handle3 = rscTableCreateOwn(handleTable9, rep);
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
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.write-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline18(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable8[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]descriptor.append-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.appendViaStream()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
        handle3 = rscTableCreateOwn(handleTable9, rep);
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
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.append-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline19(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable8[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]descriptor.get-type');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.getType()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory0).setInt8(arg1 + 0, 0, true);
      var val3 = e;
      let enum3;
      switch (val3) {
        case 'unknown': {
          enum3 = 0;
          break;
        }
        case 'block-device': {
          enum3 = 1;
          break;
        }
        case 'character-device': {
          enum3 = 2;
          break;
        }
        case 'directory': {
          enum3 = 3;
          break;
        }
        case 'fifo': {
          enum3 = 4;
          break;
        }
        case 'symbolic-link': {
          enum3 = 5;
          break;
        }
        case 'regular-file': {
          enum3 = 6;
          break;
        }
        case 'socket': {
          enum3 = 7;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val3}" is not one of the cases of descriptor-type`);
        }
      }
      dataView(memory0).setInt8(arg1 + 1, enum3, true);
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
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"][Instruction::Return]', {
    funcName: '[method]descriptor.get-type',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline20(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable8[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]descriptor.stat');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.stat()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"][Instruction::Return]', {
    funcName: '[method]descriptor.stat',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline21(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable9[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]output-stream.check-write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.checkWrite()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
            handle3 = rscTableCreateOwn(handleTable11, rep);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"][Instruction::Return]', {
    funcName: '[method]output-stream.check-write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline22(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable9[(handle1 << 1) + 1] & ~T_FLAG;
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]output-stream.write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.write(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
            handle4 = rscTableCreateOwn(handleTable11, rep);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"][Instruction::Return]', {
    funcName: '[method]output-stream.write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline23(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable9[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]output-stream.blocking-flush');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingFlush()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
            handle3 = rscTableCreateOwn(handleTable11, rep);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"][Instruction::Return]', {
    funcName: '[method]output-stream.blocking-flush',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline24(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable9[(handle1 << 1) + 1] & ~T_FLAG;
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, '[method]output-stream.blocking-write-and-flush');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingWriteAndFlush(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(1);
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
            handle4 = rscTableCreateOwn(handleTable11, rep);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"][Instruction::Return]', {
    funcName: '[method]output-stream.blocking-write-and-flush',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline25(arg0) {
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(1, false, 'get-directories');
  const ret = getDirectories();
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(1);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc1(0, 0, 4, len3 * 12);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 12;var [tuple0_0, tuple0_1] = e;
    if (!(tuple0_0 instanceof Descriptor)) {
      throw new TypeError('Resource error: Not a valid "Descriptor" resource.');
    }
    var handle1 = tuple0_0[symbolRscHandle];
    if (!handle1) {
      const rep = tuple0_0[symbolRscRep] || ++captureCnt4;
      captureTable4.set(rep, tuple0_0);
      handle1 = rscTableCreateOwn(handleTable8, rep);
    }
    dataView(memory0).setInt32(base + 0, handle1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc1, memory0);
    var len2 = utf8EncodedLen;
    dataView(memory0).setUint32(base + 8, len2, true);
    dataView(memory0).setUint32(base + 4, ptr2, true);
  }
  dataView(memory0).setUint32(arg0 + 4, len3, true);
  dataView(memory0).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"][Instruction::Return]', {
    funcName: 'get-directories',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

let exports3;
let exports4;
let exports5;
let exports6;

function trampoline48() {
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="now"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'now');
  const ret = now();
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="now"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="now"][Instruction::Return]', {
    funcName: 'now',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return toUint64(ret);
}

const handleTable28 = [T_FLAG, 0];
handleTables[28] = handleTable28;
const handleTable25 = [T_FLAG, 0];
const captureTable1= new Map();
let captureCnt1 = 0;
handleTables[25] = handleTable25;

function trampoline53(arg0) {
  var handle1 = arg0;
  var rep2 = handleTable28[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable2.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(InputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]input-stream.subscribe"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]input-stream.subscribe');
  const ret = rsc0.subscribe();
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]input-stream.subscribe"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle3 = ret[symbolRscHandle];
  if (!handle3) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle3 = rscTableCreateOwn(handleTable25, rep);
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]input-stream.subscribe"][Instruction::Return]', {
    funcName: '[method]input-stream.subscribe',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle3;
}

const handleTable27 = [T_FLAG, 0];
handleTables[27] = handleTable27;

function trampoline54(arg0) {
  var handle1 = arg0;
  var rep2 = handleTable27[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]output-stream.subscribe');
  const ret = rsc0.subscribe();
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle3 = ret[symbolRscHandle];
  if (!handle3) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle3 = rscTableCreateOwn(handleTable25, rep);
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.subscribe"][Instruction::Return]', {
    funcName: '[method]output-stream.subscribe',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle3;
}


function trampoline55(arg0) {
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-duration"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'subscribe-duration');
  const ret = subscribeDuration(BigInt.asUintN(64, arg0));
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-duration"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable25, rep);
  }
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-duration"][Instruction::Return]', {
    funcName: 'subscribe-duration',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline56(arg0) {
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-instant"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'subscribe-instant');
  const ret = subscribeInstant(BigInt.asUintN(64, arg0));
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-instant"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  if (!(ret instanceof Pollable)) {
    throw new TypeError('Resource error: Not a valid "Pollable" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt1;
    captureTable1.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable25, rep);
  }
  _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.3", function="subscribe-instant"][Instruction::Return]', {
    funcName: 'subscribe-instant',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline58() {
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-stderr');
  const ret = getStderr();
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable27, rep);
  }
  _debugLog('[iface="wasi:cli/stderr@0.2.3", function="get-stderr"][Instruction::Return]', {
    funcName: 'get-stderr',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline59() {
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-stdin');
  const ret = getStdin();
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  if (!(ret instanceof InputStream)) {
    throw new TypeError('Resource error: Not a valid "InputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt2;
    captureTable2.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable28, rep);
  }
  _debugLog('[iface="wasi:cli/stdin@0.2.3", function="get-stdin"][Instruction::Return]', {
    funcName: 'get-stdin',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline60() {
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-stdout');
  const ret = getStdout();
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  if (!(ret instanceof OutputStream)) {
    throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
  }
  var handle0 = ret[symbolRscHandle];
  if (!handle0) {
    const rep = ret[symbolRscRep] || ++captureCnt3;
    captureTable3.set(rep, ret);
    handle0 = rscTableCreateOwn(handleTable27, rep);
  }
  _debugLog('[iface="wasi:cli/stdout@0.2.3", function="get-stdout"][Instruction::Return]', {
    funcName: 'get-stdout',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return handle0;
}


function trampoline61(arg0) {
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
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'exit');
  exit(variant0);
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  _debugLog('[iface="wasi:cli/exit@0.2.3", function="exit"][Instruction::Return]', {
    funcName: 'exit',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

let exports7;
let memory1;
let exports8;
let realloc2;

function trampoline65(arg0) {
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-environment');
  const ret = getEnvironment();
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc2(0, 0, 4, len3 * 16);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 16;var [tuple0_0, tuple0_1] = e;
    var ptr1 = utf8Encode(tuple0_0, realloc2, memory1);
    var len1 = utf8EncodedLen;
    dataView(memory1).setUint32(base + 4, len1, true);
    dataView(memory1).setUint32(base + 0, ptr1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc2, memory1);
    var len2 = utf8EncodedLen;
    dataView(memory1).setUint32(base + 12, len2, true);
    dataView(memory1).setUint32(base + 8, ptr2, true);
  }
  dataView(memory1).setUint32(arg0 + 4, len3, true);
  dataView(memory1).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:cli/environment@0.2.3", function="get-environment"][Instruction::Return]', {
    funcName: 'get-environment',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline66(arg0) {
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.3", function="now"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'now');
  const ret = now$1();
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.3", function="now"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  var {seconds: v0_0, nanoseconds: v0_1 } = ret;
  dataView(memory1).setBigInt64(arg0 + 0, toUint64(v0_0), true);
  dataView(memory1).setInt32(arg0 + 8, toUint32(v0_1), true);
  _debugLog('[iface="wasi:clocks/wall-clock@0.2.3", function="now"][Instruction::Return]', {
    funcName: 'now',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable29 = [T_FLAG, 0];
handleTables[29] = handleTable29;

function trampoline67(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable29[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable0.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Error$1.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'filesystem-error-code');
  const ret = filesystemErrorCode(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant4 = ret;
  if (variant4 === null || variant4=== undefined) {
    dataView(memory1).setInt8(arg1 + 0, 0, true);
  } else {
    const e = variant4;
    dataView(memory1).setInt8(arg1 + 0, 1, true);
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
    dataView(memory1).setInt8(arg1 + 1, enum3, true);
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="filesystem-error-code"][Instruction::Return]', {
    funcName: 'filesystem-error-code',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

const handleTable26 = [T_FLAG, 0];
handleTables[26] = handleTable26;

function trampoline68(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable26[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.read-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]descriptor.read-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.readViaStream(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.read-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg2 + 0, 0, true);
      if (!(e instanceof InputStream)) {
        throw new TypeError('Resource error: Not a valid "InputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt2;
        captureTable2.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable28, rep);
      }
      dataView(memory1).setInt32(arg2 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg2 + 0, 1, true);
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
      dataView(memory1).setInt8(arg2 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.read-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.read-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline69(arg0, arg1, arg2) {
  var handle1 = arg0;
  var rep2 = handleTable26[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]descriptor.write-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.writeViaStream(BigInt.asUintN(64, arg1))};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg2 + 0, 0, true);
      if (!(e instanceof OutputStream)) {
        throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt3;
        captureTable3.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable27, rep);
      }
      dataView(memory1).setInt32(arg2 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg2 + 0, 1, true);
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
      dataView(memory1).setInt8(arg2 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.write-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.write-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline70(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable26[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]descriptor.append-via-stream');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.appendViaStream()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 0, true);
      if (!(e instanceof OutputStream)) {
        throw new TypeError('Resource error: Not a valid "OutputStream" resource.');
      }
      var handle3 = e[symbolRscHandle];
      if (!handle3) {
        const rep = e[symbolRscRep] || ++captureCnt3;
        captureTable3.set(rep, e);
        handle3 = rscTableCreateOwn(handleTable27, rep);
      }
      dataView(memory1).setInt32(arg1 + 4, handle3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 1, true);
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
      dataView(memory1).setInt8(arg1 + 4, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.append-via-stream"][Instruction::Return]', {
    funcName: '[method]descriptor.append-via-stream',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline71(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable26[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]descriptor.get-type');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.getType()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 0, true);
      var val3 = e;
      let enum3;
      switch (val3) {
        case 'unknown': {
          enum3 = 0;
          break;
        }
        case 'block-device': {
          enum3 = 1;
          break;
        }
        case 'character-device': {
          enum3 = 2;
          break;
        }
        case 'directory': {
          enum3 = 3;
          break;
        }
        case 'fifo': {
          enum3 = 4;
          break;
        }
        case 'symbolic-link': {
          enum3 = 5;
          break;
        }
        case 'regular-file': {
          enum3 = 6;
          break;
        }
        case 'socket': {
          enum3 = 7;
          break;
        }
        default: {
          if ((e) instanceof Error) {
            console.error(e);
          }
          
          throw new TypeError(`"${val3}" is not one of the cases of descriptor-type`);
        }
      }
      dataView(memory1).setInt8(arg1 + 1, enum3, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 1, true);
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
      dataView(memory1).setInt8(arg1 + 1, enum4, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.get-type"][Instruction::Return]', {
    funcName: '[method]descriptor.get-type',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline72(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable26[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable4.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(Descriptor.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]descriptor.stat');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.stat()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant12 = ret;
  switch (variant12.tag) {
    case 'ok': {
      const e = variant12.val;
      dataView(memory1).setInt8(arg1 + 0, 0, true);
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
      dataView(memory1).setInt8(arg1 + 8, enum4, true);
      dataView(memory1).setBigInt64(arg1 + 16, toUint64(v3_1), true);
      dataView(memory1).setBigInt64(arg1 + 24, toUint64(v3_2), true);
      var variant6 = v3_3;
      if (variant6 === null || variant6=== undefined) {
        dataView(memory1).setInt8(arg1 + 32, 0, true);
      } else {
        const e = variant6;
        dataView(memory1).setInt8(arg1 + 32, 1, true);
        var {seconds: v5_0, nanoseconds: v5_1 } = e;
        dataView(memory1).setBigInt64(arg1 + 40, toUint64(v5_0), true);
        dataView(memory1).setInt32(arg1 + 48, toUint32(v5_1), true);
      }
      var variant8 = v3_4;
      if (variant8 === null || variant8=== undefined) {
        dataView(memory1).setInt8(arg1 + 56, 0, true);
      } else {
        const e = variant8;
        dataView(memory1).setInt8(arg1 + 56, 1, true);
        var {seconds: v7_0, nanoseconds: v7_1 } = e;
        dataView(memory1).setBigInt64(arg1 + 64, toUint64(v7_0), true);
        dataView(memory1).setInt32(arg1 + 72, toUint32(v7_1), true);
      }
      var variant10 = v3_5;
      if (variant10 === null || variant10=== undefined) {
        dataView(memory1).setInt8(arg1 + 80, 0, true);
      } else {
        const e = variant10;
        dataView(memory1).setInt8(arg1 + 80, 1, true);
        var {seconds: v9_0, nanoseconds: v9_1 } = e;
        dataView(memory1).setBigInt64(arg1 + 88, toUint64(v9_0), true);
        dataView(memory1).setInt32(arg1 + 96, toUint32(v9_1), true);
      }
      break;
    }
    case 'err': {
      const e = variant12.val;
      dataView(memory1).setInt8(arg1 + 0, 1, true);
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
      dataView(memory1).setInt8(arg1 + 8, enum11, true);
      break;
    }
    default: {
      throw new TypeError('invalid variant specified for result');
    }
  }
  _debugLog('[iface="wasi:filesystem/types@0.2.3", function="[method]descriptor.stat"][Instruction::Return]', {
    funcName: '[method]descriptor.stat',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline73(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable27[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]output-stream.check-write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.checkWrite()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 0, true);
      dataView(memory1).setBigInt64(arg1 + 8, toUint64(e), true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 1, true);
      var variant4 = e;
      switch (variant4.tag) {
        case 'last-operation-failed': {
          const e = variant4.val;
          dataView(memory1).setInt8(arg1 + 8, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle3 = e[symbolRscHandle];
          if (!handle3) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle3 = rscTableCreateOwn(handleTable29, rep);
          }
          dataView(memory1).setInt32(arg1 + 12, handle3, true);
          break;
        }
        case 'closed': {
          dataView(memory1).setInt8(arg1 + 8, 1, true);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.check-write"][Instruction::Return]', {
    funcName: '[method]output-stream.check-write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline74(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable27[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = new Uint8Array(memory1.buffer.slice(ptr3, ptr3 + len3 * 1));
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]output-stream.write');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.write(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory1).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory1).setInt8(arg3 + 0, 1, true);
      var variant5 = e;
      switch (variant5.tag) {
        case 'last-operation-failed': {
          const e = variant5.val;
          dataView(memory1).setInt8(arg3 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle4 = e[symbolRscHandle];
          if (!handle4) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle4 = rscTableCreateOwn(handleTable29, rep);
          }
          dataView(memory1).setInt32(arg3 + 8, handle4, true);
          break;
        }
        case 'closed': {
          dataView(memory1).setInt8(arg3 + 4, 1, true);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.write"][Instruction::Return]', {
    funcName: '[method]output-stream.write',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline75(arg0, arg1) {
  var handle1 = arg0;
  var rep2 = handleTable27[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]output-stream.blocking-flush');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingFlush()};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant5 = ret;
  switch (variant5.tag) {
    case 'ok': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant5.val;
      dataView(memory1).setInt8(arg1 + 0, 1, true);
      var variant4 = e;
      switch (variant4.tag) {
        case 'last-operation-failed': {
          const e = variant4.val;
          dataView(memory1).setInt8(arg1 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle3 = e[symbolRscHandle];
          if (!handle3) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle3 = rscTableCreateOwn(handleTable29, rep);
          }
          dataView(memory1).setInt32(arg1 + 8, handle3, true);
          break;
        }
        case 'closed': {
          dataView(memory1).setInt8(arg1 + 4, 1, true);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-flush"][Instruction::Return]', {
    funcName: '[method]output-stream.blocking-flush',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline76(arg0, arg1, arg2, arg3) {
  var handle1 = arg0;
  var rep2 = handleTable27[(handle1 << 1) + 1] & ~T_FLAG;
  var rsc0 = captureTable3.get(rep2);
  if (!rsc0) {
    rsc0 = Object.create(OutputStream.prototype);
    Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
    Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
  }
  curResourceBorrows.push(rsc0);
  var ptr3 = arg1;
  var len3 = arg2;
  var result3 = new Uint8Array(memory1.buffer.slice(ptr3, ptr3 + len3 * 1));
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, '[method]output-stream.blocking-write-and-flush');
  let ret;
  try {
    ret = { tag: 'ok', val: rsc0.blockingWriteAndFlush(result3)};
  } catch (e) {
    ret = { tag: 'err', val: getErrorPayload(e) };
  }
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var variant6 = ret;
  switch (variant6.tag) {
    case 'ok': {
      const e = variant6.val;
      dataView(memory1).setInt8(arg3 + 0, 0, true);
      break;
    }
    case 'err': {
      const e = variant6.val;
      dataView(memory1).setInt8(arg3 + 0, 1, true);
      var variant5 = e;
      switch (variant5.tag) {
        case 'last-operation-failed': {
          const e = variant5.val;
          dataView(memory1).setInt8(arg3 + 4, 0, true);
          if (!(e instanceof Error$1)) {
            throw new TypeError('Resource error: Not a valid "Error" resource.');
          }
          var handle4 = e[symbolRscHandle];
          if (!handle4) {
            const rep = e[symbolRscRep] || ++captureCnt0;
            captureTable0.set(rep, e);
            handle4 = rscTableCreateOwn(handleTable29, rep);
          }
          dataView(memory1).setInt32(arg3 + 8, handle4, true);
          break;
        }
        case 'closed': {
          dataView(memory1).setInt8(arg3 + 4, 1, true);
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
  _debugLog('[iface="wasi:io/streams@0.2.3", function="[method]output-stream.blocking-write-and-flush"][Instruction::Return]', {
    funcName: '[method]output-stream.blocking-write-and-flush',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline77(arg0, arg1, arg2) {
  var len3 = arg1;
  var base3 = arg0;
  var result3 = [];
  for (let i = 0; i < len3; i++) {
    const base = base3 + i * 4;
    var handle1 = dataView(memory1).getInt32(base + 0, true);
    var rep2 = handleTable25[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable1.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(Pollable.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    result3.push(rsc0);
  }
  _debugLog('[iface="wasi:io/poll@0.2.3", function="poll"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'poll');
  const ret = poll(result3);
  _debugLog('[iface="wasi:io/poll@0.2.3", function="poll"] [Instruction::CallInterface] (sync, @ post-call)');
  for (const rsc of curResourceBorrows) {
    rsc[symbolRscHandle] = undefined;
  }
  curResourceBorrows = [];
  endCurrentTask(4);
  var val4 = ret;
  var len4 = val4.length;
  var ptr4 = realloc2(0, 0, 4, len4 * 4);
  var src4 = new Uint8Array(val4.buffer, val4.byteOffset, len4 * 4);
  (new Uint8Array(memory1.buffer, ptr4, len4 * 4)).set(src4);
  dataView(memory1).setUint32(arg2 + 4, len4, true);
  dataView(memory1).setUint32(arg2 + 0, ptr4, true);
  _debugLog('[iface="wasi:io/poll@0.2.3", function="poll"][Instruction::Return]', {
    funcName: 'poll',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline78(arg0, arg1) {
  _debugLog('[iface="wasi:random/random@0.2.3", function="get-random-bytes"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-random-bytes');
  const ret = getRandomBytes(BigInt.asUintN(64, arg0));
  _debugLog('[iface="wasi:random/random@0.2.3", function="get-random-bytes"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  var val0 = ret;
  var len0 = val0.byteLength;
  var ptr0 = realloc2(0, 0, 1, len0 * 1);
  var src0 = new Uint8Array(val0.buffer || val0, val0.byteOffset, len0 * 1);
  (new Uint8Array(memory1.buffer, ptr0, len0 * 1)).set(src0);
  dataView(memory1).setUint32(arg1 + 4, len0, true);
  dataView(memory1).setUint32(arg1 + 0, ptr0, true);
  _debugLog('[iface="wasi:random/random@0.2.3", function="get-random-bytes"][Instruction::Return]', {
    funcName: 'get-random-bytes',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}


function trampoline79(arg0) {
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"] [Instruction::CallInterface] (async? sync, @ enter)');
  const _interface_call_currentTaskID = startCurrentTask(4, false, 'get-directories');
  const ret = getDirectories();
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"] [Instruction::CallInterface] (sync, @ post-call)');
  endCurrentTask(4);
  var vec3 = ret;
  var len3 = vec3.length;
  var result3 = realloc2(0, 0, 4, len3 * 12);
  for (let i = 0; i < vec3.length; i++) {
    const e = vec3[i];
    const base = result3 + i * 12;var [tuple0_0, tuple0_1] = e;
    if (!(tuple0_0 instanceof Descriptor)) {
      throw new TypeError('Resource error: Not a valid "Descriptor" resource.');
    }
    var handle1 = tuple0_0[symbolRscHandle];
    if (!handle1) {
      const rep = tuple0_0[symbolRscRep] || ++captureCnt4;
      captureTable4.set(rep, tuple0_0);
      handle1 = rscTableCreateOwn(handleTable26, rep);
    }
    dataView(memory1).setInt32(base + 0, handle1, true);
    var ptr2 = utf8Encode(tuple0_1, realloc2, memory1);
    var len2 = utf8EncodedLen;
    dataView(memory1).setUint32(base + 8, len2, true);
    dataView(memory1).setUint32(base + 4, ptr2, true);
  }
  dataView(memory1).setUint32(arg0 + 4, len3, true);
  dataView(memory1).setUint32(arg0 + 0, result3, true);
  _debugLog('[iface="wasi:filesystem/preopens@0.2.3", function="get-directories"][Instruction::Return]', {
    funcName: 'get-directories',
    paramCount: 0,
    async: false,
    postReturn: false
  });
}

let exports9;
let postReturn0;
let postReturn1;
let postReturn2;
let postReturn3;
let realloc3;
let postReturn4;
let postReturn5;
let postReturn6;
let postReturn7;
let postReturn8;
let postReturn9;
let postReturn10;
const handleTable7 = [T_FLAG, 0];
const finalizationRegistry7 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable7, handle);
  exports0['8'](rep);
});

handleTables[7] = handleTable7;
const trampoline0 = rscTableCreateOwn.bind(null, handleTable7);
function trampoline1(handle) {
  const handleEntry = rscTableRemove(handleTable7, handle);
  if (handleEntry.own) {
    
    exports0['8'](handleEntry.rep);
  }
}
function trampoline2(handle) {
  const handleEntry = rscTableRemove(handleTable6, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable5.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable5.delete(handleEntry.rep);
    } else if (Socket[symbolCabiDispose]) {
      Socket[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline3(handle) {
  const handleEntry = rscTableRemove(handleTable8, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable4.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable4.delete(handleEntry.rep);
    } else if (Descriptor[symbolCabiDispose]) {
      Descriptor[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline4(handle) {
  const handleEntry = rscTableRemove(handleTable9, handle);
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
  const handleEntry = rscTableRemove(handleTable11, handle);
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
function trampoline6(handle) {
  const handleEntry = rscTableRemove(handleTable10, handle);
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
const handleTable15 = [T_FLAG, 0];
const finalizationRegistry15 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable15, handle);
  exports4['21'](rep);
});

handleTables[15] = handleTable15;
const trampoline26 = rscTableCreateOwn.bind(null, handleTable15);
const handleTable16 = [T_FLAG, 0];
const finalizationRegistry16 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable16, handle);
  exports4['19'](rep);
});

handleTables[16] = handleTable16;
const trampoline27 = rscTableCreateOwn.bind(null, handleTable16);
const handleTable17 = [T_FLAG, 0];
const finalizationRegistry17 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable17, handle);
  exports4['14'](rep);
});

handleTables[17] = handleTable17;
const trampoline28 = rscTableCreateOwn.bind(null, handleTable17);
const handleTable24 = [T_FLAG, 0];
const finalizationRegistry24 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable24, handle);
  exports0['8'](rep);
});

handleTables[24] = handleTable24;
function trampoline29(handle) {
  const handleEntry = rscTableRemove(handleTable24, handle);
  if (handleEntry.own) {
    
    exports0['8'](handleEntry.rep);
  }
}
function trampoline30(handle) {
  const handleEntry = rscTableRemove(handleTable16, handle);
  if (handleEntry.own) {
    
    exports4['19'](handleEntry.rep);
  }
}
function trampoline31(handle) {
  const handleEntry = rscTableRemove(handleTable15, handle);
  if (handleEntry.own) {
    
    exports4['21'](handleEntry.rep);
  }
}
function trampoline32(handle) {
  const handleEntry = rscTableRemove(handleTable17, handle);
  if (handleEntry.own) {
    
    exports4['14'](handleEntry.rep);
  }
}
const handleTable18 = [T_FLAG, 0];
const finalizationRegistry18 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable18, handle);
  exports4['15'](rep);
});

handleTables[18] = handleTable18;
function trampoline33(handle) {
  const handleEntry = rscTableRemove(handleTable18, handle);
  if (handleEntry.own) {
    
    exports4['15'](handleEntry.rep);
  }
}
const handleTable19 = [T_FLAG, 0];
const finalizationRegistry19 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable19, handle);
  exports4['18'](rep);
});

handleTables[19] = handleTable19;
function trampoline34(handle) {
  const handleEntry = rscTableRemove(handleTable19, handle);
  if (handleEntry.own) {
    
    exports4['18'](handleEntry.rep);
  }
}
const trampoline35 = rscTableCreateOwn.bind(null, handleTable18);
const trampoline36 = rscTableCreateOwn.bind(null, handleTable19);
const handleTable20 = [T_FLAG, 0];
const finalizationRegistry20 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable20, handle);
  exports4['17'](rep);
});

handleTables[20] = handleTable20;
const trampoline37 = rscTableCreateOwn.bind(null, handleTable20);
function trampoline38(handle) {
  const handleEntry = rscTableRemove(handleTable20, handle);
  if (handleEntry.own) {
    
    exports4['17'](handleEntry.rep);
  }
}
const handleTable21 = [T_FLAG, 0];
const finalizationRegistry21 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable21, handle);
  exports4['16'](rep);
});

handleTables[21] = handleTable21;
const trampoline39 = rscTableCreateOwn.bind(null, handleTable21);
function trampoline40(handle) {
  const handleEntry = rscTableRemove(handleTable21, handle);
  if (handleEntry.own) {
    
    exports4['16'](handleEntry.rep);
  }
}
const handleTable22 = [T_FLAG, 0];
const finalizationRegistry22 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable22, handle);
  exports4['13'](rep);
});

handleTables[22] = handleTable22;
const trampoline41 = rscTableCreateOwn.bind(null, handleTable22);
function trampoline42(handle) {
  const handleEntry = rscTableRemove(handleTable22, handle);
  if (handleEntry.own) {
    
    exports4['13'](handleEntry.rep);
  }
}
const trampoline44 = resourceTransferBorrow;
const handleTable23 = [T_FLAG, 0];
const finalizationRegistry23 = finalizationRegistryCreate((handle) => {
  const { rep } = rscTableRemove(handleTable23, handle);
  exports4['20'](rep);
});

handleTables[23] = handleTable23;
const trampoline46 = rscTableCreateOwn.bind(null, handleTable23);
function trampoline47(handle) {
  const handleEntry = rscTableRemove(handleTable23, handle);
  if (handleEntry.own) {
    
    exports4['20'](handleEntry.rep);
  }
}
function trampoline49(handle) {
  const handleEntry = rscTableRemove(handleTable26, handle);
  if (handleEntry.own) {
    
    const rsc = captureTable4.get(handleEntry.rep);
    if (rsc) {
      if (rsc[symbolDispose]) rsc[symbolDispose]();
      captureTable4.delete(handleEntry.rep);
    } else if (Descriptor[symbolCabiDispose]) {
      Descriptor[symbolCabiDispose](handleEntry.rep);
    }
  }
}
function trampoline50(handle) {
  const handleEntry = rscTableRemove(handleTable27, handle);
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
function trampoline51(handle) {
  const handleEntry = rscTableRemove(handleTable29, handle);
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
function trampoline52(handle) {
  const handleEntry = rscTableRemove(handleTable28, handle);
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
function trampoline57(handle) {
  const handleEntry = rscTableRemove(handleTable25, handle);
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
const trampoline64 = resourceTransferOwn;
let session010MethodSubscriptionNextSample;

class Subscription{
  constructor () {
    throw new Error('"Subscription" resource does not define a constructor');
  }
}

Subscription.prototype.nextSample = async function nextSample() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable15[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Subscription" resource.');
  }
  var handle0 = handleTable15[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.next-sample"][Instruction::CallWasm] enter', {
    funcName: '[method]subscription.next-sample',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSubscriptionNextSample');
  const ret = await session010MethodSubscriptionNextSample(handle0);
  endCurrentTask(4);
  let variant14;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant14 = undefined;
      break;
    }
    case 1: {
      var ptr2 = dataView(memory1).getUint32(ret + 8, true);
      var len2 = dataView(memory1).getUint32(ret + 12, true);
      var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
      let enum3;
      switch (dataView(memory1).getUint8(ret + 16, true)) {
        case 0: {
          enum3 = 'put';
          break;
        }
        case 1: {
          enum3 = 'delete';
          break;
        }
        default: {
          throw new TypeError('invalid discriminant specified for SampleKind');
        }
      }
      var ptr4 = dataView(memory1).getUint32(ret + 20, true);
      var len4 = dataView(memory1).getUint32(ret + 24, true);
      var result4 = new Uint8Array(memory1.buffer.slice(ptr4, ptr4 + len4 * 1));
      var ptr5 = dataView(memory1).getUint32(ret + 28, true);
      var len5 = dataView(memory1).getUint32(ret + 32, true);
      var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
      let variant6;
      switch (dataView(memory1).getUint8(ret + 40, true)) {
        case 0: {
          variant6 = undefined;
          break;
        }
        case 1: {
          variant6 = BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 48, true));
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant8;
      switch (dataView(memory1).getUint8(ret + 56, true)) {
        case 0: {
          variant8 = undefined;
          break;
        }
        case 1: {
          var ptr7 = dataView(memory1).getUint32(ret + 64, true);
          var len7 = dataView(memory1).getUint32(ret + 68, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8 = {
            sourceId: result7,
            sourceSn: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 72, true)),
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      let variant10;
      switch (dataView(memory1).getUint8(ret + 80, true)) {
        case 0: {
          variant10 = undefined;
          break;
        }
        case 1: {
          var ptr9 = dataView(memory1).getUint32(ret + 84, true);
          var len9 = dataView(memory1).getUint32(ret + 88, true);
          var result9 = new Uint8Array(memory1.buffer.slice(ptr9, ptr9 + len9 * 1));
          variant10 = result9;
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for option');
        }
      }
      var bool11 = dataView(memory1).getUint8(ret + 92, true);
      let enum12;
      switch (dataView(memory1).getUint8(ret + 93, true)) {
        case 0: {
          enum12 = 'real-time';
          break;
        }
        case 1: {
          enum12 = 'interactive-high';
          break;
        }
        case 2: {
          enum12 = 'interactive-low';
          break;
        }
        case 3: {
          enum12 = 'data-high';
          break;
        }
        case 4: {
          enum12 = 'data';
          break;
        }
        case 5: {
          enum12 = 'data-low';
          break;
        }
        case 6: {
          enum12 = 'background';
          break;
        }
        default: {
          throw new TypeError('invalid discriminant specified for Priority');
        }
      }
      let variant13;
      switch (dataView(memory1).getUint8(ret + 96, true)) {
        case 0: {
          variant13= {
            tag: 'block',
          };
          break;
        }
        case 1: {
          variant13= {
            tag: 'drop',
          };
          break;
        }
        case 2: {
          variant13= {
            tag: 'block-first',
            val: dataView(memory1).getInt32(ret + 100, true) >>> 0
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for CongestionControl');
        }
      }
      variant14 = {
        keyExpr: result2,
        kind: enum3,
        payload: result4,
        encoding: result5,
        timestampNs: variant6,
        sourceInfo: variant8,
        attachment: variant10,
        express: bool11 == 0 ? false : (bool11 == 1 ? true : throwInvalidBool()),
        priority: enum12,
        congestionControl: variant13,
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.next-sample"][Instruction::Return]', {
    funcName: '[method]subscription.next-sample',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant14;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn0(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodSubscriptionNextSampleBatch;

Subscription.prototype.nextSampleBatch = async function nextSampleBatch(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable15[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Subscription" resource.');
  }
  var handle0 = handleTable15[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.next-sample-batch"][Instruction::CallWasm] enter', {
    funcName: '[method]subscription.next-sample-batch',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSubscriptionNextSampleBatch');
  const ret = await session010MethodSubscriptionNextSampleBatch(handle0, toUint32(arg1));
  endCurrentTask(4);
  var len14 = dataView(memory1).getUint32(ret + 4, true);
  var base14 = dataView(memory1).getUint32(ret + 0, true);
  var result14 = [];
  for (let i = 0; i < len14; i++) {
    const base = base14 + i * 96;
    var ptr2 = dataView(memory1).getUint32(base + 0, true);
    var len2 = dataView(memory1).getUint32(base + 4, true);
    var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
    let enum3;
    switch (dataView(memory1).getUint8(base + 8, true)) {
      case 0: {
        enum3 = 'put';
        break;
      }
      case 1: {
        enum3 = 'delete';
        break;
      }
      default: {
        throw new TypeError('invalid discriminant specified for SampleKind');
      }
    }
    var ptr4 = dataView(memory1).getUint32(base + 12, true);
    var len4 = dataView(memory1).getUint32(base + 16, true);
    var result4 = new Uint8Array(memory1.buffer.slice(ptr4, ptr4 + len4 * 1));
    var ptr5 = dataView(memory1).getUint32(base + 20, true);
    var len5 = dataView(memory1).getUint32(base + 24, true);
    var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
    let variant6;
    switch (dataView(memory1).getUint8(base + 32, true)) {
      case 0: {
        variant6 = undefined;
        break;
      }
      case 1: {
        variant6 = BigInt.asUintN(64, dataView(memory1).getBigInt64(base + 40, true));
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for option');
      }
    }
    let variant8;
    switch (dataView(memory1).getUint8(base + 48, true)) {
      case 0: {
        variant8 = undefined;
        break;
      }
      case 1: {
        var ptr7 = dataView(memory1).getUint32(base + 56, true);
        var len7 = dataView(memory1).getUint32(base + 60, true);
        var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
        variant8 = {
          sourceId: result7,
          sourceSn: BigInt.asUintN(64, dataView(memory1).getBigInt64(base + 64, true)),
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for option');
      }
    }
    let variant10;
    switch (dataView(memory1).getUint8(base + 72, true)) {
      case 0: {
        variant10 = undefined;
        break;
      }
      case 1: {
        var ptr9 = dataView(memory1).getUint32(base + 76, true);
        var len9 = dataView(memory1).getUint32(base + 80, true);
        var result9 = new Uint8Array(memory1.buffer.slice(ptr9, ptr9 + len9 * 1));
        variant10 = result9;
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for option');
      }
    }
    var bool11 = dataView(memory1).getUint8(base + 84, true);
    let enum12;
    switch (dataView(memory1).getUint8(base + 85, true)) {
      case 0: {
        enum12 = 'real-time';
        break;
      }
      case 1: {
        enum12 = 'interactive-high';
        break;
      }
      case 2: {
        enum12 = 'interactive-low';
        break;
      }
      case 3: {
        enum12 = 'data-high';
        break;
      }
      case 4: {
        enum12 = 'data';
        break;
      }
      case 5: {
        enum12 = 'data-low';
        break;
      }
      case 6: {
        enum12 = 'background';
        break;
      }
      default: {
        throw new TypeError('invalid discriminant specified for Priority');
      }
    }
    let variant13;
    switch (dataView(memory1).getUint8(base + 88, true)) {
      case 0: {
        variant13= {
          tag: 'block',
        };
        break;
      }
      case 1: {
        variant13= {
          tag: 'drop',
        };
        break;
      }
      case 2: {
        variant13= {
          tag: 'block-first',
          val: dataView(memory1).getInt32(base + 92, true) >>> 0
        };
        break;
      }
      default: {
        throw new TypeError('invalid variant discriminant for CongestionControl');
      }
    }
    result14.push({
      keyExpr: result2,
      kind: enum3,
      payload: result4,
      encoding: result5,
      timestampNs: variant6,
      sourceInfo: variant8,
      attachment: variant10,
      express: bool11 == 0 ? false : (bool11 == 1 ? true : throwInvalidBool()),
      priority: enum12,
      congestionControl: variant13,
    });
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.next-sample-batch"][Instruction::Return]', {
    funcName: '[method]subscription.next-sample-batch',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result14;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn1(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodSubscriptionClose;

Subscription.prototype.close = async function close() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable15[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Subscription" resource.');
  }
  var handle0 = handleTable15[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.close"][Instruction::CallWasm] enter', {
    funcName: '[method]subscription.close',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSubscriptionClose');
  await session010MethodSubscriptionClose(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]subscription.close"][Instruction::Return]', {
    funcName: '[method]subscription.close',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodQueryKeyExpr;

class Query{
  constructor () {
    throw new Error('"Query" resource does not define a constructor');
  }
}

Query.prototype.keyExpr = function keyExpr() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.key-expr"][Instruction::CallWasm] enter', {
    funcName: '[method]query.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryKeyExpr');
  const ret = session010MethodQueryKeyExpr(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.key-expr"][Instruction::Return]', {
    funcName: '[method]query.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQueryParameters;

Query.prototype.parameters = function parameters() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.parameters"][Instruction::CallWasm] enter', {
    funcName: '[method]query.parameters',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryParameters');
  const ret = session010MethodQueryParameters(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.parameters"][Instruction::Return]', {
    funcName: '[method]query.parameters',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQueryPayload;

Query.prototype.payload = function payload() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.payload"][Instruction::CallWasm] enter', {
    funcName: '[method]query.payload',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryPayload');
  const ret = session010MethodQueryPayload(handle0);
  endCurrentTask(4);
  let variant3;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      var ptr2 = dataView(memory1).getUint32(ret + 4, true);
      var len2 = dataView(memory1).getUint32(ret + 8, true);
      var result2 = new Uint8Array(memory1.buffer.slice(ptr2, ptr2 + len2 * 1));
      variant3 = result2;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.payload"][Instruction::Return]', {
    funcName: '[method]query.payload',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant3;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn3(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQueryEncoding;

Query.prototype.encoding = function encoding() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.encoding"][Instruction::CallWasm] enter', {
    funcName: '[method]query.encoding',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryEncoding');
  const ret = session010MethodQueryEncoding(handle0);
  endCurrentTask(4);
  let variant3;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      var ptr2 = dataView(memory1).getUint32(ret + 4, true);
      var len2 = dataView(memory1).getUint32(ret + 8, true);
      var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
      variant3 = result2;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.encoding"][Instruction::Return]', {
    funcName: '[method]query.encoding',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant3;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn3(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQueryReply;

Query.prototype.reply = async function reply(arg1, arg2, arg3) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var val3 = arg2;
  var len3 = val3.byteLength;
  var ptr3 = realloc3(0, 0, 1, len3 * 1);
  var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
  (new Uint8Array(memory1.buffer, ptr3, len3 * 1)).set(src3);
  var ptr4 = utf8Encode(arg3, realloc3, memory1);
  var len4 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply"][Instruction::CallWasm] enter', {
    funcName: '[method]query.reply',
    paramCount: 7,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryReply');
  const ret = await session010MethodQueryReply(handle0, ptr2, len2, ptr3, len3, ptr4, len4);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant10= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply"][Instruction::Return]', {
    funcName: '[method]query.reply',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQueryReplyWithOptions;

Query.prototype.replyWithOptions = function replyWithOptions(arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8) {
  var ptr0 = realloc3(0, 0, 8, 80);
  var handle2 = this[symbolRscHandle];
  if (!handle2 || (handleTable20[(handle2 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle1 = handleTable20[(handle2 << 1) + 1] & ~T_FLAG;
  dataView(memory1).setInt32(ptr0 + 0, handle1, true);
  var ptr3 = utf8Encode(arg1, realloc3, memory1);
  var len3 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 8, len3, true);
  dataView(memory1).setUint32(ptr0 + 4, ptr3, true);
  var val4 = arg2;
  var len4 = val4.byteLength;
  var ptr4 = realloc3(0, 0, 1, len4 * 1);
  var src4 = new Uint8Array(val4.buffer || val4, val4.byteOffset, len4 * 1);
  (new Uint8Array(memory1.buffer, ptr4, len4 * 1)).set(src4);
  dataView(memory1).setUint32(ptr0 + 16, len4, true);
  dataView(memory1).setUint32(ptr0 + 12, ptr4, true);
  var variant6 = arg3;
  if (variant6 === null || variant6=== undefined) {
    dataView(memory1).setInt8(ptr0 + 20, 0, true);
  } else {
    const e = variant6;
    dataView(memory1).setInt8(ptr0 + 20, 1, true);
    var ptr5 = utf8Encode(e, realloc3, memory1);
    var len5 = utf8EncodedLen;
    dataView(memory1).setUint32(ptr0 + 28, len5, true);
    dataView(memory1).setUint32(ptr0 + 24, ptr5, true);
  }
  var variant8 = arg4;
  if (variant8 === null || variant8=== undefined) {
    dataView(memory1).setInt8(ptr0 + 32, 0, true);
  } else {
    const e = variant8;
    dataView(memory1).setInt8(ptr0 + 32, 1, true);
    var val7 = e;
    var len7 = val7.byteLength;
    var ptr7 = realloc3(0, 0, 1, len7 * 1);
    var src7 = new Uint8Array(val7.buffer || val7, val7.byteOffset, len7 * 1);
    (new Uint8Array(memory1.buffer, ptr7, len7 * 1)).set(src7);
    dataView(memory1).setUint32(ptr0 + 40, len7, true);
    dataView(memory1).setUint32(ptr0 + 36, ptr7, true);
  }
  var variant10 = arg5;
  if (variant10 === null || variant10=== undefined) {
    dataView(memory1).setInt8(ptr0 + 44, 0, true);
  } else {
    const e = variant10;
    dataView(memory1).setInt8(ptr0 + 44, 1, true);
    var val9 = e;
    let enum9;
    switch (val9) {
      case 'real-time': {
        enum9 = 0;
        break;
      }
      case 'interactive-high': {
        enum9 = 1;
        break;
      }
      case 'interactive-low': {
        enum9 = 2;
        break;
      }
      case 'data-high': {
        enum9 = 3;
        break;
      }
      case 'data': {
        enum9 = 4;
        break;
      }
      case 'data-low': {
        enum9 = 5;
        break;
      }
      case 'background': {
        enum9 = 6;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val9}" is not one of the cases of priority`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 45, enum9, true);
  }
  var variant12 = arg6;
  if (variant12 === null || variant12=== undefined) {
    dataView(memory1).setInt8(ptr0 + 48, 0, true);
  } else {
    const e = variant12;
    dataView(memory1).setInt8(ptr0 + 48, 1, true);
    var variant11 = e;
    switch (variant11.tag) {
      case 'block': {
        dataView(memory1).setInt8(ptr0 + 52, 0, true);
        break;
      }
      case 'drop': {
        dataView(memory1).setInt8(ptr0 + 52, 1, true);
        break;
      }
      case 'block-first': {
        const e = variant11.val;
        dataView(memory1).setInt8(ptr0 + 52, 2, true);
        dataView(memory1).setInt32(ptr0 + 56, toUint32(e), true);
        break;
      }
      default: {
        throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant11.tag)}\` (received \`${variant11}\`) specified for \`CongestionControl\``);
      }
    }
  }
  var variant13 = arg7;
  if (variant13 === null || variant13=== undefined) {
    dataView(memory1).setInt8(ptr0 + 60, 0, true);
  } else {
    const e = variant13;
    dataView(memory1).setInt8(ptr0 + 60, 1, true);
    dataView(memory1).setInt8(ptr0 + 61, e ? 1 : 0, true);
  }
  var variant14 = arg8;
  if (variant14 === null || variant14=== undefined) {
    dataView(memory1).setInt8(ptr0 + 64, 0, true);
  } else {
    const e = variant14;
    dataView(memory1).setInt8(ptr0 + 64, 1, true);
    dataView(memory1).setBigInt64(ptr0 + 72, toUint64(e), true);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]query.reply-with-options',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryReplyWithOptions');
  const ret = session010MethodQueryReplyWithOptions(ptr0);
  endCurrentTask(4);
  let variant20;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant20= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant19;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr15 = dataView(memory1).getUint32(ret + 8, true);
          var len15 = dataView(memory1).getUint32(ret + 12, true);
          var result15 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr15, len15));
          variant19= {
            tag: 'config-parse',
            val: result15
          };
          break;
        }
        case 1: {
          var ptr16 = dataView(memory1).getUint32(ret + 8, true);
          var len16 = dataView(memory1).getUint32(ret + 12, true);
          var result16 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr16, len16));
          variant19= {
            tag: 'connect-failed',
            val: result16
          };
          break;
        }
        case 2: {
          variant19= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr17 = dataView(memory1).getUint32(ret + 8, true);
          var len17 = dataView(memory1).getUint32(ret + 12, true);
          var result17 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr17, len17));
          variant19= {
            tag: 'invalid-key-expr',
            val: result17
          };
          break;
        }
        case 4: {
          var ptr18 = dataView(memory1).getUint32(ret + 8, true);
          var len18 = dataView(memory1).getUint32(ret + 12, true);
          var result18 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr18, len18));
          variant19= {
            tag: 'other',
            val: result18
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant20= {
        tag: 'err',
        val: variant19
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-with-options"][Instruction::Return]', {
    funcName: '[method]query.reply-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant20;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQueryReplyDel;

Query.prototype.replyDel = function replyDel(arg1, arg2) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant4 = arg2;
  let variant4_0;
  let variant4_1;
  let variant4_2;
  if (variant4 === null || variant4=== undefined) {
    variant4_0 = 0;
    variant4_1 = 0;
    variant4_2 = 0;
  } else {
    const e = variant4;
    var val3 = e;
    var len3 = val3.byteLength;
    var ptr3 = realloc3(0, 0, 1, len3 * 1);
    var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
    (new Uint8Array(memory1.buffer, ptr3, len3 * 1)).set(src3);
    variant4_0 = 1;
    variant4_1 = ptr3;
    variant4_2 = len3;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-del"][Instruction::CallWasm] enter', {
    funcName: '[method]query.reply-del',
    paramCount: 6,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryReplyDel');
  const ret = session010MethodQueryReplyDel(handle0, ptr2, len2, variant4_0, variant4_1, variant4_2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant10= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-del"][Instruction::Return]', {
    funcName: '[method]query.reply-del',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQueryReplyError;

Query.prototype.replyError = async function replyError(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-error"][Instruction::CallWasm] enter', {
    funcName: '[method]query.reply-error',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryReplyError');
  const ret = await session010MethodQueryReplyError(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant8= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-error"][Instruction::Return]', {
    funcName: '[method]query.reply-error',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQueryReplyErrorWithEncoding;

Query.prototype.replyErrorWithEncoding = function replyErrorWithEncoding(arg1, arg2) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant4 = arg2;
  let variant4_0;
  let variant4_1;
  let variant4_2;
  if (variant4 === null || variant4=== undefined) {
    variant4_0 = 0;
    variant4_1 = 0;
    variant4_2 = 0;
  } else {
    const e = variant4;
    var ptr3 = utf8Encode(e, realloc3, memory1);
    var len3 = utf8EncodedLen;
    variant4_0 = 1;
    variant4_1 = ptr3;
    variant4_2 = len3;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-error-with-encoding"][Instruction::CallWasm] enter', {
    funcName: '[method]query.reply-error-with-encoding',
    paramCount: 6,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryReplyErrorWithEncoding');
  const ret = session010MethodQueryReplyErrorWithEncoding(handle0, ptr2, len2, variant4_0, variant4_1, variant4_2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant10= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.reply-error-with-encoding"][Instruction::Return]', {
    funcName: '[method]query.reply-error-with-encoding',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQueryFinish;

Query.prototype.finish = function finish() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable20[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Query" resource.');
  }
  var handle0 = handleTable20[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.finish"][Instruction::CallWasm] enter', {
    funcName: '[method]query.finish',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryFinish');
  session010MethodQueryFinish(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]query.finish"][Instruction::Return]', {
    funcName: '[method]query.finish',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodQueryableNextQuery;

class Queryable{
  constructor () {
    throw new Error('"Queryable" resource does not define a constructor');
  }
}

Queryable.prototype.nextQuery = async function nextQuery() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable19[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Queryable" resource.');
  }
  var handle0 = handleTable19[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]queryable.next-query"][Instruction::CallWasm] enter', {
    funcName: '[method]queryable.next-query',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryableNextQuery');
  const ret = await session010MethodQueryableNextQuery(handle0);
  endCurrentTask(4);
  let variant4;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant4 = undefined;
      break;
    }
    case 1: {
      var handle3 = dataView(memory1).getInt32(ret + 4, true);
      var rsc2 = new.target === Query ? this : Object.create(Query.prototype);
      Object.defineProperty(rsc2, symbolRscHandle, { writable: true, value: handle3});
      finalizationRegistry20.register(rsc2, handle3, rsc2);
      Object.defineProperty(rsc2, symbolDispose, { writable: true, value: function () {
        finalizationRegistry20.unregister(rsc2);
        rscTableRemove(handleTable20, handle3);
        rsc2[symbolDispose] = emptyFunc;
        rsc2[symbolRscHandle] = undefined;
        exports4['17'](handleTable20[(handle3 << 1) + 1] & ~T_FLAG);
      }});
      variant4 = rsc2;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]queryable.next-query"][Instruction::Return]', {
    funcName: '[method]queryable.next-query',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return variant4;
};
let session010MethodQueryableClose;

Queryable.prototype.close = async function close() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable19[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Queryable" resource.');
  }
  var handle0 = handleTable19[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]queryable.close"][Instruction::CallWasm] enter', {
    funcName: '[method]queryable.close',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQueryableClose');
  await session010MethodQueryableClose(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]queryable.close"][Instruction::Return]', {
    funcName: '[method]queryable.close',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodReplyStreamNextReply;

class ReplyStream{
  constructor () {
    throw new Error('"ReplyStream" resource does not define a constructor');
  }
}

ReplyStream.prototype.nextReply = async function nextReply() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable16[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "ReplyStream" resource.');
  }
  var handle0 = handleTable16[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]reply-stream.next-reply"][Instruction::CallWasm] enter', {
    funcName: '[method]reply-stream.next-reply',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodReplyStreamNextReply');
  const ret = await session010MethodReplyStreamNextReply(handle0);
  endCurrentTask(4);
  let variant14;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant14 = undefined;
      break;
    }
    case 1: {
      let variant13;
      switch (dataView(memory1).getUint8(ret + 8, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 16, true);
          var len2 = dataView(memory1).getUint32(ret + 20, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          var ptr3 = dataView(memory1).getUint32(ret + 24, true);
          var len3 = dataView(memory1).getUint32(ret + 28, true);
          var result3 = new Uint8Array(memory1.buffer.slice(ptr3, ptr3 + len3 * 1));
          var ptr4 = dataView(memory1).getUint32(ret + 32, true);
          var len4 = dataView(memory1).getUint32(ret + 36, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          let variant5;
          switch (dataView(memory1).getUint8(ret + 40, true)) {
            case 0: {
              variant5 = undefined;
              break;
            }
            case 1: {
              variant5 = BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 48, true));
              break;
            }
            default: {
              throw new TypeError('invalid variant discriminant for option');
            }
          }
          let variant7;
          switch (dataView(memory1).getUint8(ret + 56, true)) {
            case 0: {
              variant7 = undefined;
              break;
            }
            case 1: {
              var ptr6 = dataView(memory1).getUint32(ret + 64, true);
              var len6 = dataView(memory1).getUint32(ret + 68, true);
              var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
              variant7 = {
                sourceId: result6,
                sourceSn: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 72, true)),
              };
              break;
            }
            default: {
              throw new TypeError('invalid variant discriminant for option');
            }
          }
          let variant9;
          switch (dataView(memory1).getUint8(ret + 80, true)) {
            case 0: {
              variant9 = undefined;
              break;
            }
            case 1: {
              var ptr8 = dataView(memory1).getUint32(ret + 84, true);
              var len8 = dataView(memory1).getUint32(ret + 88, true);
              var result8 = new Uint8Array(memory1.buffer.slice(ptr8, ptr8 + len8 * 1));
              variant9 = result8;
              break;
            }
            default: {
              throw new TypeError('invalid variant discriminant for option');
            }
          }
          variant13= {
            tag: 'ok',
            val: {
              keyExpr: result2,
              payload: result3,
              encoding: result4,
              timestampNs: variant5,
              sourceInfo: variant7,
              attachment: variant9,
            }
          };
          break;
        }
        case 1: {
          var ptr10 = dataView(memory1).getUint32(ret + 16, true);
          var len10 = dataView(memory1).getUint32(ret + 20, true);
          var result10 = new Uint8Array(memory1.buffer.slice(ptr10, ptr10 + len10 * 1));
          var ptr11 = dataView(memory1).getUint32(ret + 24, true);
          var len11 = dataView(memory1).getUint32(ret + 28, true);
          var result11 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr11, len11));
          var ptr12 = dataView(memory1).getUint32(ret + 32, true);
          var len12 = dataView(memory1).getUint32(ret + 36, true);
          var result12 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr12, len12));
          variant13= {
            tag: 'err',
            val: {
              payload: result10,
              encoding: result11,
              message: result12,
            }
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for ReplyResult');
        }
      }
      variant14 = variant13;
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]reply-stream.next-reply"][Instruction::Return]', {
    funcName: '[method]reply-stream.next-reply',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant14;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn5(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodReplyStreamClose;

ReplyStream.prototype.close = async function close() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable16[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "ReplyStream" resource.');
  }
  var handle0 = handleTable16[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]reply-stream.close"][Instruction::CallWasm] enter', {
    funcName: '[method]reply-stream.close',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodReplyStreamClose');
  await session010MethodReplyStreamClose(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]reply-stream.close"][Instruction::Return]', {
    funcName: '[method]reply-stream.close',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodMatchingListenerNextStatus;

class MatchingListener{
  constructor () {
    throw new Error('"MatchingListener" resource does not define a constructor');
  }
}

MatchingListener.prototype.nextStatus = function nextStatus() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable17[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "MatchingListener" resource.');
  }
  var handle0 = handleTable17[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]matching-listener.next-status"][Instruction::CallWasm] enter', {
    funcName: '[method]matching-listener.next-status',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodMatchingListenerNextStatus');
  const ret = session010MethodMatchingListenerNextStatus(handle0);
  endCurrentTask(4);
  let variant3;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant3 = undefined;
      break;
    }
    case 1: {
      var bool2 = dataView(memory1).getUint8(ret + 1, true);
      variant3 = bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool());
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]matching-listener.next-status"][Instruction::Return]', {
    funcName: '[method]matching-listener.next-status',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return variant3;
};
let session010MethodMatchingListenerUndeclare;

MatchingListener.prototype.undeclare = function undeclare() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable17[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "MatchingListener" resource.');
  }
  var handle0 = handleTable17[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]matching-listener.undeclare"][Instruction::CallWasm] enter', {
    funcName: '[method]matching-listener.undeclare',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodMatchingListenerUndeclare');
  session010MethodMatchingListenerUndeclare(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]matching-listener.undeclare"][Instruction::Return]', {
    funcName: '[method]matching-listener.undeclare',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodQuerierKeyExpr;

class Querier{
  constructor () {
    throw new Error('"Querier" resource does not define a constructor');
  }
}

Querier.prototype.keyExpr = function keyExpr() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.key-expr"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierKeyExpr');
  const ret = session010MethodQuerierKeyExpr(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.key-expr"][Instruction::Return]', {
    funcName: '[method]querier.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQuerierId;

Querier.prototype.id = function id() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.id"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.id',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierId');
  const ret = session010MethodQuerierId(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.id"][Instruction::Return]', {
    funcName: '[method]querier.id',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodQuerierGet;

Querier.prototype.get = function get(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  var variant3 = arg1;
  let variant3_0;
  let variant3_1;
  let variant3_2;
  if (variant3 === null || variant3=== undefined) {
    variant3_0 = 0;
    variant3_1 = 0;
    variant3_2 = 0;
  } else {
    const e = variant3;
    var val2 = e;
    var len2 = val2.byteLength;
    var ptr2 = realloc3(0, 0, 1, len2 * 1);
    var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
    (new Uint8Array(memory1.buffer, ptr2, len2 * 1)).set(src2);
    variant3_0 = 1;
    variant3_1 = ptr2;
    variant3_2 = len2;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.get"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.get',
    paramCount: 4,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierGet');
  const ret = session010MethodQuerierGet(handle0, variant3_0, variant3_1, variant3_2);
  endCurrentTask(4);
  let variant11;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle5 = dataView(memory1).getInt32(ret + 4, true);
      var rsc4 = new.target === ReplyStream ? this : Object.create(ReplyStream.prototype);
      Object.defineProperty(rsc4, symbolRscHandle, { writable: true, value: handle5});
      finalizationRegistry16.register(rsc4, handle5, rsc4);
      Object.defineProperty(rsc4, symbolDispose, { writable: true, value: function () {
        finalizationRegistry16.unregister(rsc4);
        rscTableRemove(handleTable16, handle5);
        rsc4[symbolDispose] = emptyFunc;
        rsc4[symbolRscHandle] = undefined;
        exports4['19'](handleTable16[(handle5 << 1) + 1] & ~T_FLAG);
      }});
      variant11= {
        tag: 'ok',
        val: rsc4
      };
      break;
    }
    case 1: {
      let variant10;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant10= {
            tag: 'config-parse',
            val: result6
          };
          break;
        }
        case 1: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant10= {
            tag: 'connect-failed',
            val: result7
          };
          break;
        }
        case 2: {
          variant10= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant10= {
            tag: 'invalid-key-expr',
            val: result8
          };
          break;
        }
        case 4: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant10= {
            tag: 'other',
            val: result9
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant11= {
        tag: 'err',
        val: variant10
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.get"][Instruction::Return]', {
    funcName: '[method]querier.get',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant11;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQuerierMatchingStatus;

Querier.prototype.matchingStatus = function matchingStatus() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.matching-status"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.matching-status',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierMatchingStatus');
  const ret = session010MethodQuerierMatchingStatus(handle0);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var bool2 = dataView(memory1).getUint8(ret + 4, true);
      variant8= {
        tag: 'ok',
        val: bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool())
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.matching-status"][Instruction::Return]', {
    funcName: '[method]querier.matching-status',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQuerierDeclareMatchingListener;

Querier.prototype.declareMatchingListener = function declareMatchingListener() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.declare-matching-listener"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.declare-matching-listener',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierDeclareMatchingListener');
  const ret = session010MethodQuerierDeclareMatchingListener(handle0);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle3 = dataView(memory1).getInt32(ret + 4, true);
      var rsc2 = new.target === MatchingListener ? this : Object.create(MatchingListener.prototype);
      Object.defineProperty(rsc2, symbolRscHandle, { writable: true, value: handle3});
      finalizationRegistry17.register(rsc2, handle3, rsc2);
      Object.defineProperty(rsc2, symbolDispose, { writable: true, value: function () {
        finalizationRegistry17.unregister(rsc2);
        rscTableRemove(handleTable17, handle3);
        rsc2[symbolDispose] = emptyFunc;
        rsc2[symbolRscHandle] = undefined;
        exports4['14'](handleTable17[(handle3 << 1) + 1] & ~T_FLAG);
      }});
      variant9= {
        tag: 'ok',
        val: rsc2
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.declare-matching-listener"][Instruction::Return]', {
    funcName: '[method]querier.declare-matching-listener',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodQuerierUndeclare;

Querier.prototype.undeclare = function undeclare() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable21[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Querier" resource.');
  }
  var handle0 = handleTable21[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.undeclare"][Instruction::CallWasm] enter', {
    funcName: '[method]querier.undeclare',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodQuerierUndeclare');
  session010MethodQuerierUndeclare(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]querier.undeclare"][Instruction::Return]', {
    funcName: '[method]querier.undeclare',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodLivelinessTokenUndeclare;

class LivelinessToken{
  constructor () {
    throw new Error('"LivelinessToken" resource does not define a constructor');
  }
}

LivelinessToken.prototype.undeclare = function undeclare() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable22[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "LivelinessToken" resource.');
  }
  var handle0 = handleTable22[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]liveliness-token.undeclare"][Instruction::CallWasm] enter', {
    funcName: '[method]liveliness-token.undeclare',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodLivelinessTokenUndeclare');
  session010MethodLivelinessTokenUndeclare(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]liveliness-token.undeclare"][Instruction::Return]', {
    funcName: '[method]liveliness-token.undeclare',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodPublisherKeyExpr;

class Publisher{
  constructor () {
    throw new Error('"Publisher" resource does not define a constructor');
  }
}

Publisher.prototype.keyExpr = function keyExpr() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.key-expr"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherKeyExpr');
  const ret = session010MethodPublisherKeyExpr(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.key-expr"][Instruction::Return]', {
    funcName: '[method]publisher.key-expr',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodPublisherId;

Publisher.prototype.id = function id() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.id"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.id',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherId');
  const ret = session010MethodPublisherId(handle0);
  endCurrentTask(4);
  var ptr2 = dataView(memory1).getUint32(ret + 0, true);
  var len2 = dataView(memory1).getUint32(ret + 4, true);
  var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.id"][Instruction::Return]', {
    funcName: '[method]publisher.id',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result2;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodPublisherPut;

Publisher.prototype.put = function put(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  var val2 = arg1;
  var len2 = val2.byteLength;
  var ptr2 = realloc3(0, 0, 1, len2 * 1);
  var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
  (new Uint8Array(memory1.buffer, ptr2, len2 * 1)).set(src2);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.put"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.put',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherPut');
  const ret = session010MethodPublisherPut(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant8= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.put"][Instruction::Return]', {
    funcName: '[method]publisher.put',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherPutWithOptions;

Publisher.prototype.putWithOptions = function putWithOptions(arg1, arg2, arg3) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  var val2 = arg1;
  var len2 = val2.byteLength;
  var ptr2 = realloc3(0, 0, 1, len2 * 1);
  var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
  (new Uint8Array(memory1.buffer, ptr2, len2 * 1)).set(src2);
  var variant4 = arg2;
  let variant4_0;
  let variant4_1;
  let variant4_2;
  if (variant4 === null || variant4=== undefined) {
    variant4_0 = 0;
    variant4_1 = 0;
    variant4_2 = 0;
  } else {
    const e = variant4;
    var val3 = e;
    var len3 = val3.byteLength;
    var ptr3 = realloc3(0, 0, 1, len3 * 1);
    var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
    (new Uint8Array(memory1.buffer, ptr3, len3 * 1)).set(src3);
    variant4_0 = 1;
    variant4_1 = ptr3;
    variant4_2 = len3;
  }
  var variant6 = arg3;
  let variant6_0;
  let variant6_1;
  let variant6_2;
  if (variant6 === null || variant6=== undefined) {
    variant6_0 = 0;
    variant6_1 = 0;
    variant6_2 = 0;
  } else {
    const e = variant6;
    var ptr5 = utf8Encode(e, realloc3, memory1);
    var len5 = utf8EncodedLen;
    variant6_0 = 1;
    variant6_1 = ptr5;
    variant6_2 = len5;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.put-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.put-with-options',
    paramCount: 9,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherPutWithOptions');
  const ret = session010MethodPublisherPutWithOptions(handle0, ptr2, len2, variant4_0, variant4_1, variant4_2, variant6_0, variant6_1, variant6_2);
  endCurrentTask(4);
  let variant12;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant12= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant11;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant11= {
            tag: 'config-parse',
            val: result7
          };
          break;
        }
        case 1: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant11= {
            tag: 'connect-failed',
            val: result8
          };
          break;
        }
        case 2: {
          variant11= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant11= {
            tag: 'invalid-key-expr',
            val: result9
          };
          break;
        }
        case 4: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant11= {
            tag: 'other',
            val: result10
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant12= {
        tag: 'err',
        val: variant11
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.put-with-options"][Instruction::Return]', {
    funcName: '[method]publisher.put-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant12;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherDelete;

Publisher.prototype.delete = function $delete() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.delete"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.delete',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherDelete');
  const ret = session010MethodPublisherDelete(handle0);
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.delete"][Instruction::Return]', {
    funcName: '[method]publisher.delete',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherDeleteWithOptions;

Publisher.prototype.deleteWithOptions = function deleteWithOptions(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  var variant3 = arg1;
  let variant3_0;
  let variant3_1;
  let variant3_2;
  if (variant3 === null || variant3=== undefined) {
    variant3_0 = 0;
    variant3_1 = 0;
    variant3_2 = 0;
  } else {
    const e = variant3;
    var val2 = e;
    var len2 = val2.byteLength;
    var ptr2 = realloc3(0, 0, 1, len2 * 1);
    var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
    (new Uint8Array(memory1.buffer, ptr2, len2 * 1)).set(src2);
    variant3_0 = 1;
    variant3_1 = ptr2;
    variant3_2 = len2;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.delete-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.delete-with-options',
    paramCount: 4,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherDeleteWithOptions');
  const ret = session010MethodPublisherDeleteWithOptions(handle0, variant3_0, variant3_1, variant3_2);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant9= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.delete-with-options"][Instruction::Return]', {
    funcName: '[method]publisher.delete-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherMatchingStatus;

Publisher.prototype.matchingStatus = function matchingStatus() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.matching-status"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.matching-status',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherMatchingStatus');
  const ret = session010MethodPublisherMatchingStatus(handle0);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var bool2 = dataView(memory1).getUint8(ret + 4, true);
      variant8= {
        tag: 'ok',
        val: bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool())
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.matching-status"][Instruction::Return]', {
    funcName: '[method]publisher.matching-status',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherDeclareMatchingListener;

Publisher.prototype.declareMatchingListener = function declareMatchingListener() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.declare-matching-listener"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.declare-matching-listener',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherDeclareMatchingListener');
  const ret = session010MethodPublisherDeclareMatchingListener(handle0);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle3 = dataView(memory1).getInt32(ret + 4, true);
      var rsc2 = new.target === MatchingListener ? this : Object.create(MatchingListener.prototype);
      Object.defineProperty(rsc2, symbolRscHandle, { writable: true, value: handle3});
      finalizationRegistry17.register(rsc2, handle3, rsc2);
      Object.defineProperty(rsc2, symbolDispose, { writable: true, value: function () {
        finalizationRegistry17.unregister(rsc2);
        rscTableRemove(handleTable17, handle3);
        rsc2[symbolDispose] = emptyFunc;
        rsc2[symbolRscHandle] = undefined;
        exports4['14'](handleTable17[(handle3 << 1) + 1] & ~T_FLAG);
      }});
      variant9= {
        tag: 'ok',
        val: rsc2
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.declare-matching-listener"][Instruction::Return]', {
    funcName: '[method]publisher.declare-matching-listener',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodPublisherUndeclare;

Publisher.prototype.undeclare = function undeclare() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable18[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Publisher" resource.');
  }
  var handle0 = handleTable18[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.undeclare"][Instruction::CallWasm] enter', {
    funcName: '[method]publisher.undeclare',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodPublisherUndeclare');
  session010MethodPublisherUndeclare(handle0);
  endCurrentTask(4);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]publisher.undeclare"][Instruction::Return]', {
    funcName: '[method]publisher.undeclare',
    paramCount: 0,
    async: false,
    postReturn: false
  });
};
let session010MethodSessionPut;

class Session{
  constructor () {
    throw new Error('"Session" resource does not define a constructor');
  }
}

Session.prototype.put = async function put(arg1, arg2) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var val3 = arg2;
  var len3 = val3.byteLength;
  var ptr3 = realloc3(0, 0, 1, len3 * 1);
  var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
  (new Uint8Array(memory1.buffer, ptr3, len3 * 1)).set(src3);
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put"][Instruction::CallWasm] enter', {
    funcName: '[method]session.put',
    paramCount: 5,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionPut');
  const ret = await session010MethodSessionPut(handle0, ptr2, len2, ptr3, len3);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant9= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put"][Instruction::Return]', {
    funcName: '[method]session.put',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionNewTimestamp;

Session.prototype.newTimestamp = function newTimestamp() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.new-timestamp"][Instruction::CallWasm] enter', {
    funcName: '[method]session.new-timestamp',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionNewTimestamp');
  const ret = session010MethodSessionNewTimestamp(handle0);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr2 = dataView(memory1).getUint32(ret + 16, true);
      var len2 = dataView(memory1).getUint32(ret + 20, true);
      var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
      variant8= {
        tag: 'ok',
        val: {
          ntp64: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 8, true)),
          zid: result2,
        }
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 8, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 12, true);
          var len3 = dataView(memory1).getUint32(ret + 16, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 12, true);
          var len4 = dataView(memory1).getUint32(ret + 16, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 12, true);
          var len5 = dataView(memory1).getUint32(ret + 16, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 12, true);
          var len6 = dataView(memory1).getUint32(ret + 16, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.new-timestamp"][Instruction::Return]', {
    funcName: '[method]session.new-timestamp',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn6(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionZid;

Session.prototype.zid = function zid() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.zid"][Instruction::CallWasm] enter', {
    funcName: '[method]session.zid',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionZid');
  const ret = session010MethodSessionZid(handle0);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr2 = dataView(memory1).getUint32(ret + 4, true);
      var len2 = dataView(memory1).getUint32(ret + 8, true);
      var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
      variant8= {
        tag: 'ok',
        val: result2
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.zid"][Instruction::Return]', {
    funcName: '[method]session.zid',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn7(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionIsClosed;

Session.prototype.isClosed = function isClosed() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.is-closed"][Instruction::CallWasm] enter', {
    funcName: '[method]session.is-closed',
    paramCount: 1,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionIsClosed');
  const ret = session010MethodSessionIsClosed(handle0);
  endCurrentTask(4);
  var bool2 = ret;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.is-closed"][Instruction::Return]', {
    funcName: '[method]session.is-closed',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool());
};
let session010MethodSessionDeclareKeyexpr;

Session.prototype.declareKeyexpr = function declareKeyexpr(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-keyexpr"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-keyexpr',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclareKeyexpr');
  const ret = session010MethodSessionDeclareKeyexpr(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr3 = dataView(memory1).getUint32(ret + 4, true);
      var len3 = dataView(memory1).getUint32(ret + 8, true);
      var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
      variant9= {
        tag: 'ok',
        val: result3
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-keyexpr"][Instruction::Return]', {
    funcName: '[method]session.declare-keyexpr',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn7(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionGetConfig;

Session.prototype.getConfig = function getConfig(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get-config"][Instruction::CallWasm] enter', {
    funcName: '[method]session.get-config',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionGetConfig');
  const ret = session010MethodSessionGetConfig(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant9;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr3 = dataView(memory1).getUint32(ret + 4, true);
      var len3 = dataView(memory1).getUint32(ret + 8, true);
      var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
      variant9= {
        tag: 'ok',
        val: result3
      };
      break;
    }
    case 1: {
      let variant8;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant8= {
            tag: 'config-parse',
            val: result4
          };
          break;
        }
        case 1: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant8= {
            tag: 'connect-failed',
            val: result5
          };
          break;
        }
        case 2: {
          variant8= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant8= {
            tag: 'invalid-key-expr',
            val: result6
          };
          break;
        }
        case 4: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant8= {
            tag: 'other',
            val: result7
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant9= {
        tag: 'err',
        val: variant8
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get-config"][Instruction::Return]', {
    funcName: '[method]session.get-config',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant9;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn7(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionInfo;

Session.prototype.info = function info() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.info"][Instruction::CallWasm] enter', {
    funcName: '[method]session.info',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionInfo');
  const ret = session010MethodSessionInfo(handle0);
  endCurrentTask(4);
  let variant12;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr2 = dataView(memory1).getUint32(ret + 4, true);
      var len2 = dataView(memory1).getUint32(ret + 8, true);
      var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
      var len4 = dataView(memory1).getUint32(ret + 16, true);
      var base4 = dataView(memory1).getUint32(ret + 12, true);
      var result4 = [];
      for (let i = 0; i < len4; i++) {
        const base = base4 + i * 8;
        var ptr3 = dataView(memory1).getUint32(base + 0, true);
        var len3 = dataView(memory1).getUint32(base + 4, true);
        var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
        result4.push(result3);
      }
      var len6 = dataView(memory1).getUint32(ret + 24, true);
      var base6 = dataView(memory1).getUint32(ret + 20, true);
      var result6 = [];
      for (let i = 0; i < len6; i++) {
        const base = base6 + i * 8;
        var ptr5 = dataView(memory1).getUint32(base + 0, true);
        var len5 = dataView(memory1).getUint32(base + 4, true);
        var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
        result6.push(result5);
      }
      variant12= {
        tag: 'ok',
        val: {
          zid: result2,
          routers: result4,
          peers: result6,
        }
      };
      break;
    }
    case 1: {
      let variant11;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant11= {
            tag: 'config-parse',
            val: result7
          };
          break;
        }
        case 1: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant11= {
            tag: 'connect-failed',
            val: result8
          };
          break;
        }
        case 2: {
          variant11= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant11= {
            tag: 'invalid-key-expr',
            val: result9
          };
          break;
        }
        case 4: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant11= {
            tag: 'other',
            val: result10
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant12= {
        tag: 'err',
        val: variant11
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.info"][Instruction::Return]', {
    funcName: '[method]session.info',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant12;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn8(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDelete;

Session.prototype.delete = function $delete(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.delete"][Instruction::CallWasm] enter', {
    funcName: '[method]session.delete',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDelete');
  const ret = session010MethodSessionDelete(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant8= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.delete"][Instruction::Return]', {
    funcName: '[method]session.delete',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionPutWithOptions;

Session.prototype.putWithOptions = function putWithOptions(arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8) {
  var ptr0 = realloc3(0, 0, 4, 64);
  var handle2 = this[symbolRscHandle];
  if (!handle2 || (handleTable23[(handle2 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle1 = handleTable23[(handle2 << 1) + 1] & ~T_FLAG;
  dataView(memory1).setInt32(ptr0 + 0, handle1, true);
  var ptr3 = utf8Encode(arg1, realloc3, memory1);
  var len3 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 8, len3, true);
  dataView(memory1).setUint32(ptr0 + 4, ptr3, true);
  var val4 = arg2;
  var len4 = val4.byteLength;
  var ptr4 = realloc3(0, 0, 1, len4 * 1);
  var src4 = new Uint8Array(val4.buffer || val4, val4.byteOffset, len4 * 1);
  (new Uint8Array(memory1.buffer, ptr4, len4 * 1)).set(src4);
  dataView(memory1).setUint32(ptr0 + 16, len4, true);
  dataView(memory1).setUint32(ptr0 + 12, ptr4, true);
  var variant6 = arg3;
  if (variant6 === null || variant6=== undefined) {
    dataView(memory1).setInt8(ptr0 + 20, 0, true);
  } else {
    const e = variant6;
    dataView(memory1).setInt8(ptr0 + 20, 1, true);
    var variant5 = e;
    switch (variant5.tag) {
      case 'block': {
        dataView(memory1).setInt8(ptr0 + 24, 0, true);
        break;
      }
      case 'drop': {
        dataView(memory1).setInt8(ptr0 + 24, 1, true);
        break;
      }
      case 'block-first': {
        const e = variant5.val;
        dataView(memory1).setInt8(ptr0 + 24, 2, true);
        dataView(memory1).setInt32(ptr0 + 28, toUint32(e), true);
        break;
      }
      default: {
        throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant5.tag)}\` (received \`${variant5}\`) specified for \`CongestionControl\``);
      }
    }
  }
  var variant8 = arg4;
  if (variant8 === null || variant8=== undefined) {
    dataView(memory1).setInt8(ptr0 + 32, 0, true);
  } else {
    const e = variant8;
    dataView(memory1).setInt8(ptr0 + 32, 1, true);
    var val7 = e;
    var len7 = val7.byteLength;
    var ptr7 = realloc3(0, 0, 1, len7 * 1);
    var src7 = new Uint8Array(val7.buffer || val7, val7.byteOffset, len7 * 1);
    (new Uint8Array(memory1.buffer, ptr7, len7 * 1)).set(src7);
    dataView(memory1).setUint32(ptr0 + 40, len7, true);
    dataView(memory1).setUint32(ptr0 + 36, ptr7, true);
  }
  var variant10 = arg5;
  if (variant10 === null || variant10=== undefined) {
    dataView(memory1).setInt8(ptr0 + 44, 0, true);
  } else {
    const e = variant10;
    dataView(memory1).setInt8(ptr0 + 44, 1, true);
    var val9 = e;
    let enum9;
    switch (val9) {
      case 'real-time': {
        enum9 = 0;
        break;
      }
      case 'interactive-high': {
        enum9 = 1;
        break;
      }
      case 'interactive-low': {
        enum9 = 2;
        break;
      }
      case 'data-high': {
        enum9 = 3;
        break;
      }
      case 'data': {
        enum9 = 4;
        break;
      }
      case 'data-low': {
        enum9 = 5;
        break;
      }
      case 'background': {
        enum9 = 6;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val9}" is not one of the cases of priority`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 45, enum9, true);
  }
  var variant12 = arg6;
  if (variant12 === null || variant12=== undefined) {
    dataView(memory1).setInt8(ptr0 + 46, 0, true);
  } else {
    const e = variant12;
    dataView(memory1).setInt8(ptr0 + 46, 1, true);
    var val11 = e;
    let enum11;
    switch (val11) {
      case 'best-effort': {
        enum11 = 0;
        break;
      }
      case 'reliable': {
        enum11 = 1;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val11}" is not one of the cases of reliability`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 47, enum11, true);
  }
  var variant13 = arg7;
  if (variant13 === null || variant13=== undefined) {
    dataView(memory1).setInt8(ptr0 + 48, 0, true);
  } else {
    const e = variant13;
    dataView(memory1).setInt8(ptr0 + 48, 1, true);
    dataView(memory1).setInt8(ptr0 + 49, e ? 1 : 0, true);
  }
  var variant15 = arg8;
  if (variant15 === null || variant15=== undefined) {
    dataView(memory1).setInt8(ptr0 + 52, 0, true);
  } else {
    const e = variant15;
    dataView(memory1).setInt8(ptr0 + 52, 1, true);
    var ptr14 = utf8Encode(e, realloc3, memory1);
    var len14 = utf8EncodedLen;
    dataView(memory1).setUint32(ptr0 + 60, len14, true);
    dataView(memory1).setUint32(ptr0 + 56, ptr14, true);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]session.put-with-options',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionPutWithOptions');
  const ret = session010MethodSessionPutWithOptions(ptr0);
  endCurrentTask(4);
  let variant21;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant21= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant20;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr16 = dataView(memory1).getUint32(ret + 8, true);
          var len16 = dataView(memory1).getUint32(ret + 12, true);
          var result16 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr16, len16));
          variant20= {
            tag: 'config-parse',
            val: result16
          };
          break;
        }
        case 1: {
          var ptr17 = dataView(memory1).getUint32(ret + 8, true);
          var len17 = dataView(memory1).getUint32(ret + 12, true);
          var result17 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr17, len17));
          variant20= {
            tag: 'connect-failed',
            val: result17
          };
          break;
        }
        case 2: {
          variant20= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr18 = dataView(memory1).getUint32(ret + 8, true);
          var len18 = dataView(memory1).getUint32(ret + 12, true);
          var result18 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr18, len18));
          variant20= {
            tag: 'invalid-key-expr',
            val: result18
          };
          break;
        }
        case 4: {
          var ptr19 = dataView(memory1).getUint32(ret + 8, true);
          var len19 = dataView(memory1).getUint32(ret + 12, true);
          var result19 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr19, len19));
          variant20= {
            tag: 'other',
            val: result19
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant21= {
        tag: 'err',
        val: variant20
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put-with-options"][Instruction::Return]', {
    funcName: '[method]session.put-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant21;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionPutStats;

Session.prototype.putStats = function putStats() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put-stats"][Instruction::CallWasm] enter', {
    funcName: '[method]session.put-stats',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionPutStats');
  const ret = session010MethodSessionPutStats(handle0);
  endCurrentTask(4);
  let variant2;
  switch (dataView(memory1).getUint8(ret + 16, true)) {
    case 0: {
      variant2 = undefined;
      break;
    }
    case 1: {
      variant2 = BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 24, true));
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for option');
    }
  }
  var len4 = dataView(memory1).getUint32(ret + 92, true);
  var base4 = dataView(memory1).getUint32(ret + 88, true);
  var result4 = [];
  for (let i = 0; i < len4; i++) {
    const base = base4 + i * 16;
    var ptr3 = dataView(memory1).getUint32(base + 0, true);
    var len3 = dataView(memory1).getUint32(base + 4, true);
    var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
    result4.push({
      zid: result3,
      count: BigInt.asUintN(64, dataView(memory1).getBigInt64(base + 8, true)),
    });
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.put-stats"][Instruction::Return]', {
    funcName: '[method]session.put-stats',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = {
    totalPuts: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 0, true)),
    putErrors: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 8, true)),
    lastPutTimestampNs: variant2,
    dropped: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 32, true)),
    subscriberDrops: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 40, true)),
    dropsByReason: {
      queueFull: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 48, true)),
      faceClosed: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 56, true)),
      unknownSubscriber: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 64, true)),
      timeout: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 72, true)),
      other: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 80, true)),
    },
    dropsBySubscriber: result4,
    dropsBySubscriberEvicted: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 96, true)),
    resetEpoch: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 104, true)),
    dropsBySubscriberCap: BigInt.asUintN(64, dataView(memory1).getBigInt64(ret + 112, true)),
  };
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn9(ret);
  cstate.mayLeave = true;
  return retCopy;
  
};
let session010MethodSessionResetPutStats;

Session.prototype.resetPutStats = function resetPutStats() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.reset-put-stats"][Instruction::CallWasm] enter', {
    funcName: '[method]session.reset-put-stats',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionResetPutStats');
  const ret = session010MethodSessionResetPutStats(handle0);
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.reset-put-stats"][Instruction::Return]', {
    funcName: '[method]session.reset-put-stats',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionResetPutStatsAtEpoch;

Session.prototype.resetPutStatsAtEpoch = function resetPutStatsAtEpoch(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.reset-put-stats-at-epoch"][Instruction::CallWasm] enter', {
    funcName: '[method]session.reset-put-stats-at-epoch',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionResetPutStatsAtEpoch');
  const ret = session010MethodSessionResetPutStatsAtEpoch(handle0, toUint64(arg1));
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.reset-put-stats-at-epoch"][Instruction::Return]', {
    funcName: '[method]session.reset-put-stats-at-epoch',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionSubscribe;

Session.prototype.subscribe = async function subscribe(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.subscribe"][Instruction::CallWasm] enter', {
    funcName: '[method]session.subscribe',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionSubscribe');
  const ret = await session010MethodSessionSubscribe(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle4 = dataView(memory1).getInt32(ret + 4, true);
      var rsc3 = new.target === Subscription ? this : Object.create(Subscription.prototype);
      Object.defineProperty(rsc3, symbolRscHandle, { writable: true, value: handle4});
      finalizationRegistry15.register(rsc3, handle4, rsc3);
      Object.defineProperty(rsc3, symbolDispose, { writable: true, value: function () {
        finalizationRegistry15.unregister(rsc3);
        rscTableRemove(handleTable15, handle4);
        rsc3[symbolDispose] = emptyFunc;
        rsc3[symbolRscHandle] = undefined;
        exports4['21'](handleTable15[(handle4 << 1) + 1] & ~T_FLAG);
      }});
      variant10= {
        tag: 'ok',
        val: rsc3
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.subscribe"][Instruction::Return]', {
    funcName: '[method]session.subscribe',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionSubscribeWithOptions;

Session.prototype.subscribeWithOptions = function subscribeWithOptions(arg1, arg2) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant4 = arg2;
  let variant4_0;
  let variant4_1;
  if (variant4 === null || variant4=== undefined) {
    variant4_0 = 0;
    variant4_1 = 0;
  } else {
    const e = variant4;
    var val3 = e;
    let enum3;
    switch (val3) {
      case 'session-local': {
        enum3 = 0;
        break;
      }
      case 'remote': {
        enum3 = 1;
        break;
      }
      case 'any': {
        enum3 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val3}" is not one of the cases of locality`);
      }
    }
    variant4_0 = 1;
    variant4_1 = enum3;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.subscribe-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]session.subscribe-with-options',
    paramCount: 5,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionSubscribeWithOptions');
  const ret = session010MethodSessionSubscribeWithOptions(handle0, ptr2, len2, variant4_0, variant4_1);
  endCurrentTask(4);
  let variant12;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle6 = dataView(memory1).getInt32(ret + 4, true);
      var rsc5 = new.target === Subscription ? this : Object.create(Subscription.prototype);
      Object.defineProperty(rsc5, symbolRscHandle, { writable: true, value: handle6});
      finalizationRegistry15.register(rsc5, handle6, rsc5);
      Object.defineProperty(rsc5, symbolDispose, { writable: true, value: function () {
        finalizationRegistry15.unregister(rsc5);
        rscTableRemove(handleTable15, handle6);
        rsc5[symbolDispose] = emptyFunc;
        rsc5[symbolRscHandle] = undefined;
        exports4['21'](handleTable15[(handle6 << 1) + 1] & ~T_FLAG);
      }});
      variant12= {
        tag: 'ok',
        val: rsc5
      };
      break;
    }
    case 1: {
      let variant11;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant11= {
            tag: 'config-parse',
            val: result7
          };
          break;
        }
        case 1: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant11= {
            tag: 'connect-failed',
            val: result8
          };
          break;
        }
        case 2: {
          variant11= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant11= {
            tag: 'invalid-key-expr',
            val: result9
          };
          break;
        }
        case 4: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant11= {
            tag: 'other',
            val: result10
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant12= {
        tag: 'err',
        val: variant11
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.subscribe-with-options"][Instruction::Return]', {
    funcName: '[method]session.subscribe-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant12;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDeclareQueryable;

Session.prototype.declareQueryable = async function declareQueryable(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-queryable"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-queryable',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclareQueryable');
  const ret = await session010MethodSessionDeclareQueryable(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle4 = dataView(memory1).getInt32(ret + 4, true);
      var rsc3 = new.target === Queryable ? this : Object.create(Queryable.prototype);
      Object.defineProperty(rsc3, symbolRscHandle, { writable: true, value: handle4});
      finalizationRegistry19.register(rsc3, handle4, rsc3);
      Object.defineProperty(rsc3, symbolDispose, { writable: true, value: function () {
        finalizationRegistry19.unregister(rsc3);
        rscTableRemove(handleTable19, handle4);
        rsc3[symbolDispose] = emptyFunc;
        rsc3[symbolRscHandle] = undefined;
        exports4['18'](handleTable19[(handle4 << 1) + 1] & ~T_FLAG);
      }});
      variant10= {
        tag: 'ok',
        val: rsc3
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-queryable"][Instruction::Return]', {
    funcName: '[method]session.declare-queryable',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDeclareQueryableWithOptions;

Session.prototype.declareQueryableWithOptions = function declareQueryableWithOptions(arg1, arg2, arg3) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant3 = arg2;
  let variant3_0;
  let variant3_1;
  if (variant3 === null || variant3=== undefined) {
    variant3_0 = 0;
    variant3_1 = 0;
  } else {
    const e = variant3;
    variant3_0 = 1;
    variant3_1 = e ? 1 : 0;
  }
  var variant5 = arg3;
  let variant5_0;
  let variant5_1;
  if (variant5 === null || variant5=== undefined) {
    variant5_0 = 0;
    variant5_1 = 0;
  } else {
    const e = variant5;
    var val4 = e;
    let enum4;
    switch (val4) {
      case 'session-local': {
        enum4 = 0;
        break;
      }
      case 'remote': {
        enum4 = 1;
        break;
      }
      case 'any': {
        enum4 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val4}" is not one of the cases of locality`);
      }
    }
    variant5_0 = 1;
    variant5_1 = enum4;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-queryable-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-queryable-with-options',
    paramCount: 7,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclareQueryableWithOptions');
  const ret = session010MethodSessionDeclareQueryableWithOptions(handle0, ptr2, len2, variant3_0, variant3_1, variant5_0, variant5_1);
  endCurrentTask(4);
  let variant13;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle7 = dataView(memory1).getInt32(ret + 4, true);
      var rsc6 = new.target === Queryable ? this : Object.create(Queryable.prototype);
      Object.defineProperty(rsc6, symbolRscHandle, { writable: true, value: handle7});
      finalizationRegistry19.register(rsc6, handle7, rsc6);
      Object.defineProperty(rsc6, symbolDispose, { writable: true, value: function () {
        finalizationRegistry19.unregister(rsc6);
        rscTableRemove(handleTable19, handle7);
        rsc6[symbolDispose] = emptyFunc;
        rsc6[symbolRscHandle] = undefined;
        exports4['18'](handleTable19[(handle7 << 1) + 1] & ~T_FLAG);
      }});
      variant13= {
        tag: 'ok',
        val: rsc6
      };
      break;
    }
    case 1: {
      let variant12;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant12= {
            tag: 'config-parse',
            val: result8
          };
          break;
        }
        case 1: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant12= {
            tag: 'connect-failed',
            val: result9
          };
          break;
        }
        case 2: {
          variant12= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant12= {
            tag: 'invalid-key-expr',
            val: result10
          };
          break;
        }
        case 4: {
          var ptr11 = dataView(memory1).getUint32(ret + 8, true);
          var len11 = dataView(memory1).getUint32(ret + 12, true);
          var result11 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr11, len11));
          variant12= {
            tag: 'other',
            val: result11
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant13= {
        tag: 'err',
        val: variant12
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-queryable-with-options"][Instruction::Return]', {
    funcName: '[method]session.declare-queryable-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant13;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDeclareQuerier;

Session.prototype.declareQuerier = function declareQuerier(arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8) {
  var ptr0 = realloc3(0, 0, 8, 72);
  var handle2 = this[symbolRscHandle];
  if (!handle2 || (handleTable23[(handle2 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle1 = handleTable23[(handle2 << 1) + 1] & ~T_FLAG;
  dataView(memory1).setInt32(ptr0 + 0, handle1, true);
  var ptr3 = utf8Encode(arg1, realloc3, memory1);
  var len3 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 8, len3, true);
  dataView(memory1).setUint32(ptr0 + 4, ptr3, true);
  var variant5 = arg2;
  if (variant5 === null || variant5=== undefined) {
    dataView(memory1).setInt8(ptr0 + 12, 0, true);
  } else {
    const e = variant5;
    dataView(memory1).setInt8(ptr0 + 12, 1, true);
    var val4 = e;
    let enum4;
    switch (val4) {
      case 'best-matching': {
        enum4 = 0;
        break;
      }
      case 'all': {
        enum4 = 1;
        break;
      }
      case 'all-complete': {
        enum4 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val4}" is not one of the cases of query-target`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 13, enum4, true);
  }
  var variant8 = arg3;
  if (variant8 === null || variant8=== undefined) {
    dataView(memory1).setInt8(ptr0 + 16, 0, true);
  } else {
    const e = variant8;
    dataView(memory1).setInt8(ptr0 + 16, 1, true);
    var {mode: v6_0 } = e;
    var ptr7 = utf8Encode(v6_0, realloc3, memory1);
    var len7 = utf8EncodedLen;
    dataView(memory1).setUint32(ptr0 + 24, len7, true);
    dataView(memory1).setUint32(ptr0 + 20, ptr7, true);
  }
  var variant9 = arg4;
  if (variant9 === null || variant9=== undefined) {
    dataView(memory1).setInt8(ptr0 + 32, 0, true);
  } else {
    const e = variant9;
    dataView(memory1).setInt8(ptr0 + 32, 1, true);
    dataView(memory1).setBigInt64(ptr0 + 40, toUint64(e), true);
  }
  var variant11 = arg5;
  if (variant11 === null || variant11=== undefined) {
    dataView(memory1).setInt8(ptr0 + 48, 0, true);
  } else {
    const e = variant11;
    dataView(memory1).setInt8(ptr0 + 48, 1, true);
    var variant10 = e;
    switch (variant10.tag) {
      case 'block': {
        dataView(memory1).setInt8(ptr0 + 52, 0, true);
        break;
      }
      case 'drop': {
        dataView(memory1).setInt8(ptr0 + 52, 1, true);
        break;
      }
      case 'block-first': {
        const e = variant10.val;
        dataView(memory1).setInt8(ptr0 + 52, 2, true);
        dataView(memory1).setInt32(ptr0 + 56, toUint32(e), true);
        break;
      }
      default: {
        throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant10.tag)}\` (received \`${variant10}\`) specified for \`CongestionControl\``);
      }
    }
  }
  var variant13 = arg6;
  if (variant13 === null || variant13=== undefined) {
    dataView(memory1).setInt8(ptr0 + 60, 0, true);
  } else {
    const e = variant13;
    dataView(memory1).setInt8(ptr0 + 60, 1, true);
    var val12 = e;
    let enum12;
    switch (val12) {
      case 'real-time': {
        enum12 = 0;
        break;
      }
      case 'interactive-high': {
        enum12 = 1;
        break;
      }
      case 'interactive-low': {
        enum12 = 2;
        break;
      }
      case 'data-high': {
        enum12 = 3;
        break;
      }
      case 'data': {
        enum12 = 4;
        break;
      }
      case 'data-low': {
        enum12 = 5;
        break;
      }
      case 'background': {
        enum12 = 6;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val12}" is not one of the cases of priority`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 61, enum12, true);
  }
  var variant14 = arg7;
  if (variant14 === null || variant14=== undefined) {
    dataView(memory1).setInt8(ptr0 + 62, 0, true);
  } else {
    const e = variant14;
    dataView(memory1).setInt8(ptr0 + 62, 1, true);
    dataView(memory1).setInt8(ptr0 + 63, e ? 1 : 0, true);
  }
  var variant16 = arg8;
  if (variant16 === null || variant16=== undefined) {
    dataView(memory1).setInt8(ptr0 + 64, 0, true);
  } else {
    const e = variant16;
    dataView(memory1).setInt8(ptr0 + 64, 1, true);
    var val15 = e;
    let enum15;
    switch (val15) {
      case 'session-local': {
        enum15 = 0;
        break;
      }
      case 'remote': {
        enum15 = 1;
        break;
      }
      case 'any': {
        enum15 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val15}" is not one of the cases of locality`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 65, enum15, true);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-querier"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-querier',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclareQuerier');
  const ret = session010MethodSessionDeclareQuerier(ptr0);
  endCurrentTask(4);
  let variant24;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle18 = dataView(memory1).getInt32(ret + 4, true);
      var rsc17 = new.target === Querier ? this : Object.create(Querier.prototype);
      Object.defineProperty(rsc17, symbolRscHandle, { writable: true, value: handle18});
      finalizationRegistry21.register(rsc17, handle18, rsc17);
      Object.defineProperty(rsc17, symbolDispose, { writable: true, value: function () {
        finalizationRegistry21.unregister(rsc17);
        rscTableRemove(handleTable21, handle18);
        rsc17[symbolDispose] = emptyFunc;
        rsc17[symbolRscHandle] = undefined;
        exports4['16'](handleTable21[(handle18 << 1) + 1] & ~T_FLAG);
      }});
      variant24= {
        tag: 'ok',
        val: rsc17
      };
      break;
    }
    case 1: {
      let variant23;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr19 = dataView(memory1).getUint32(ret + 8, true);
          var len19 = dataView(memory1).getUint32(ret + 12, true);
          var result19 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr19, len19));
          variant23= {
            tag: 'config-parse',
            val: result19
          };
          break;
        }
        case 1: {
          var ptr20 = dataView(memory1).getUint32(ret + 8, true);
          var len20 = dataView(memory1).getUint32(ret + 12, true);
          var result20 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr20, len20));
          variant23= {
            tag: 'connect-failed',
            val: result20
          };
          break;
        }
        case 2: {
          variant23= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr21 = dataView(memory1).getUint32(ret + 8, true);
          var len21 = dataView(memory1).getUint32(ret + 12, true);
          var result21 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr21, len21));
          variant23= {
            tag: 'invalid-key-expr',
            val: result21
          };
          break;
        }
        case 4: {
          var ptr22 = dataView(memory1).getUint32(ret + 8, true);
          var len22 = dataView(memory1).getUint32(ret + 12, true);
          var result22 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr22, len22));
          variant23= {
            tag: 'other',
            val: result22
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant24= {
        tag: 'err',
        val: variant23
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-querier"][Instruction::Return]', {
    funcName: '[method]session.declare-querier',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant24;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionLivelinessDeclareToken;

Session.prototype.livelinessDeclareToken = function livelinessDeclareToken(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-declare-token"][Instruction::CallWasm] enter', {
    funcName: '[method]session.liveliness-declare-token',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionLivelinessDeclareToken');
  const ret = session010MethodSessionLivelinessDeclareToken(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle4 = dataView(memory1).getInt32(ret + 4, true);
      var rsc3 = new.target === LivelinessToken ? this : Object.create(LivelinessToken.prototype);
      Object.defineProperty(rsc3, symbolRscHandle, { writable: true, value: handle4});
      finalizationRegistry22.register(rsc3, handle4, rsc3);
      Object.defineProperty(rsc3, symbolDispose, { writable: true, value: function () {
        finalizationRegistry22.unregister(rsc3);
        rscTableRemove(handleTable22, handle4);
        rsc3[symbolDispose] = emptyFunc;
        rsc3[symbolRscHandle] = undefined;
        exports4['13'](handleTable22[(handle4 << 1) + 1] & ~T_FLAG);
      }});
      variant10= {
        tag: 'ok',
        val: rsc3
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-declare-token"][Instruction::Return]', {
    funcName: '[method]session.liveliness-declare-token',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionLivelinessDeclareSubscriber;

Session.prototype.livelinessDeclareSubscriber = function livelinessDeclareSubscriber(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-declare-subscriber"][Instruction::CallWasm] enter', {
    funcName: '[method]session.liveliness-declare-subscriber',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionLivelinessDeclareSubscriber');
  const ret = session010MethodSessionLivelinessDeclareSubscriber(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle4 = dataView(memory1).getInt32(ret + 4, true);
      var rsc3 = new.target === Subscription ? this : Object.create(Subscription.prototype);
      Object.defineProperty(rsc3, symbolRscHandle, { writable: true, value: handle4});
      finalizationRegistry15.register(rsc3, handle4, rsc3);
      Object.defineProperty(rsc3, symbolDispose, { writable: true, value: function () {
        finalizationRegistry15.unregister(rsc3);
        rscTableRemove(handleTable15, handle4);
        rsc3[symbolDispose] = emptyFunc;
        rsc3[symbolRscHandle] = undefined;
        exports4['21'](handleTable15[(handle4 << 1) + 1] & ~T_FLAG);
      }});
      variant10= {
        tag: 'ok',
        val: rsc3
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-declare-subscriber"][Instruction::Return]', {
    funcName: '[method]session.liveliness-declare-subscriber',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionLivelinessGet;

Session.prototype.livelinessGet = function livelinessGet(arg1, arg2) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant3 = arg2;
  let variant3_0;
  let variant3_1;
  if (variant3 === null || variant3=== undefined) {
    variant3_0 = 0;
    variant3_1 = 0n;
  } else {
    const e = variant3;
    variant3_0 = 1;
    variant3_1 = toUint64(e);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-get"][Instruction::CallWasm] enter', {
    funcName: '[method]session.liveliness-get',
    paramCount: 5,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionLivelinessGet');
  const ret = session010MethodSessionLivelinessGet(handle0, ptr2, len2, variant3_0, variant3_1);
  endCurrentTask(4);
  let variant11;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle5 = dataView(memory1).getInt32(ret + 4, true);
      var rsc4 = new.target === ReplyStream ? this : Object.create(ReplyStream.prototype);
      Object.defineProperty(rsc4, symbolRscHandle, { writable: true, value: handle5});
      finalizationRegistry16.register(rsc4, handle5, rsc4);
      Object.defineProperty(rsc4, symbolDispose, { writable: true, value: function () {
        finalizationRegistry16.unregister(rsc4);
        rscTableRemove(handleTable16, handle5);
        rsc4[symbolDispose] = emptyFunc;
        rsc4[symbolRscHandle] = undefined;
        exports4['19'](handleTable16[(handle5 << 1) + 1] & ~T_FLAG);
      }});
      variant11= {
        tag: 'ok',
        val: rsc4
      };
      break;
    }
    case 1: {
      let variant10;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant10= {
            tag: 'config-parse',
            val: result6
          };
          break;
        }
        case 1: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant10= {
            tag: 'connect-failed',
            val: result7
          };
          break;
        }
        case 2: {
          variant10= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant10= {
            tag: 'invalid-key-expr',
            val: result8
          };
          break;
        }
        case 4: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant10= {
            tag: 'other',
            val: result9
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant11= {
        tag: 'err',
        val: variant10
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.liveliness-get"][Instruction::Return]', {
    funcName: '[method]session.liveliness-get',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant11;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDeclarePublisher;

Session.prototype.declarePublisher = function declarePublisher(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-publisher"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-publisher',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclarePublisher');
  const ret = session010MethodSessionDeclarePublisher(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant10;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle4 = dataView(memory1).getInt32(ret + 4, true);
      var rsc3 = new.target === Publisher ? this : Object.create(Publisher.prototype);
      Object.defineProperty(rsc3, symbolRscHandle, { writable: true, value: handle4});
      finalizationRegistry18.register(rsc3, handle4, rsc3);
      Object.defineProperty(rsc3, symbolDispose, { writable: true, value: function () {
        finalizationRegistry18.unregister(rsc3);
        rscTableRemove(handleTable18, handle4);
        rsc3[symbolDispose] = emptyFunc;
        rsc3[symbolRscHandle] = undefined;
        exports4['15'](handleTable18[(handle4 << 1) + 1] & ~T_FLAG);
      }});
      variant10= {
        tag: 'ok',
        val: rsc3
      };
      break;
    }
    case 1: {
      let variant9;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant9= {
            tag: 'config-parse',
            val: result5
          };
          break;
        }
        case 1: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant9= {
            tag: 'connect-failed',
            val: result6
          };
          break;
        }
        case 2: {
          variant9= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr7 = dataView(memory1).getUint32(ret + 8, true);
          var len7 = dataView(memory1).getUint32(ret + 12, true);
          var result7 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr7, len7));
          variant9= {
            tag: 'invalid-key-expr',
            val: result7
          };
          break;
        }
        case 4: {
          var ptr8 = dataView(memory1).getUint32(ret + 8, true);
          var len8 = dataView(memory1).getUint32(ret + 12, true);
          var result8 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr8, len8));
          variant9= {
            tag: 'other',
            val: result8
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant10= {
        tag: 'err',
        val: variant9
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-publisher"][Instruction::Return]', {
    funcName: '[method]session.declare-publisher',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant10;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionDeclarePublisherWithOptions;

Session.prototype.declarePublisherWithOptions = function declarePublisherWithOptions(arg1, arg2, arg3, arg4, arg5, arg6, arg7) {
  var ptr0 = realloc3(0, 0, 4, 48);
  var handle2 = this[symbolRscHandle];
  if (!handle2 || (handleTable23[(handle2 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle1 = handleTable23[(handle2 << 1) + 1] & ~T_FLAG;
  dataView(memory1).setInt32(ptr0 + 0, handle1, true);
  var ptr3 = utf8Encode(arg1, realloc3, memory1);
  var len3 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 8, len3, true);
  dataView(memory1).setUint32(ptr0 + 4, ptr3, true);
  var variant5 = arg2;
  if (variant5 === null || variant5=== undefined) {
    dataView(memory1).setInt8(ptr0 + 12, 0, true);
  } else {
    const e = variant5;
    dataView(memory1).setInt8(ptr0 + 12, 1, true);
    var variant4 = e;
    switch (variant4.tag) {
      case 'block': {
        dataView(memory1).setInt8(ptr0 + 16, 0, true);
        break;
      }
      case 'drop': {
        dataView(memory1).setInt8(ptr0 + 16, 1, true);
        break;
      }
      case 'block-first': {
        const e = variant4.val;
        dataView(memory1).setInt8(ptr0 + 16, 2, true);
        dataView(memory1).setInt32(ptr0 + 20, toUint32(e), true);
        break;
      }
      default: {
        throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant4.tag)}\` (received \`${variant4}\`) specified for \`CongestionControl\``);
      }
    }
  }
  var variant7 = arg3;
  if (variant7 === null || variant7=== undefined) {
    dataView(memory1).setInt8(ptr0 + 24, 0, true);
  } else {
    const e = variant7;
    dataView(memory1).setInt8(ptr0 + 24, 1, true);
    var val6 = e;
    let enum6;
    switch (val6) {
      case 'real-time': {
        enum6 = 0;
        break;
      }
      case 'interactive-high': {
        enum6 = 1;
        break;
      }
      case 'interactive-low': {
        enum6 = 2;
        break;
      }
      case 'data-high': {
        enum6 = 3;
        break;
      }
      case 'data': {
        enum6 = 4;
        break;
      }
      case 'data-low': {
        enum6 = 5;
        break;
      }
      case 'background': {
        enum6 = 6;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val6}" is not one of the cases of priority`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 25, enum6, true);
  }
  var variant9 = arg4;
  if (variant9 === null || variant9=== undefined) {
    dataView(memory1).setInt8(ptr0 + 26, 0, true);
  } else {
    const e = variant9;
    dataView(memory1).setInt8(ptr0 + 26, 1, true);
    var val8 = e;
    let enum8;
    switch (val8) {
      case 'best-effort': {
        enum8 = 0;
        break;
      }
      case 'reliable': {
        enum8 = 1;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val8}" is not one of the cases of reliability`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 27, enum8, true);
  }
  var variant10 = arg5;
  if (variant10 === null || variant10=== undefined) {
    dataView(memory1).setInt8(ptr0 + 28, 0, true);
  } else {
    const e = variant10;
    dataView(memory1).setInt8(ptr0 + 28, 1, true);
    dataView(memory1).setInt8(ptr0 + 29, e ? 1 : 0, true);
  }
  var variant12 = arg6;
  if (variant12 === null || variant12=== undefined) {
    dataView(memory1).setInt8(ptr0 + 32, 0, true);
  } else {
    const e = variant12;
    dataView(memory1).setInt8(ptr0 + 32, 1, true);
    var ptr11 = utf8Encode(e, realloc3, memory1);
    var len11 = utf8EncodedLen;
    dataView(memory1).setUint32(ptr0 + 40, len11, true);
    dataView(memory1).setUint32(ptr0 + 36, ptr11, true);
  }
  var variant14 = arg7;
  if (variant14 === null || variant14=== undefined) {
    dataView(memory1).setInt8(ptr0 + 44, 0, true);
  } else {
    const e = variant14;
    dataView(memory1).setInt8(ptr0 + 44, 1, true);
    var val13 = e;
    let enum13;
    switch (val13) {
      case 'session-local': {
        enum13 = 0;
        break;
      }
      case 'remote': {
        enum13 = 1;
        break;
      }
      case 'any': {
        enum13 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val13}" is not one of the cases of locality`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 45, enum13, true);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-publisher-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]session.declare-publisher-with-options',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionDeclarePublisherWithOptions');
  const ret = session010MethodSessionDeclarePublisherWithOptions(ptr0);
  endCurrentTask(4);
  let variant22;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle16 = dataView(memory1).getInt32(ret + 4, true);
      var rsc15 = new.target === Publisher ? this : Object.create(Publisher.prototype);
      Object.defineProperty(rsc15, symbolRscHandle, { writable: true, value: handle16});
      finalizationRegistry18.register(rsc15, handle16, rsc15);
      Object.defineProperty(rsc15, symbolDispose, { writable: true, value: function () {
        finalizationRegistry18.unregister(rsc15);
        rscTableRemove(handleTable18, handle16);
        rsc15[symbolDispose] = emptyFunc;
        rsc15[symbolRscHandle] = undefined;
        exports4['15'](handleTable18[(handle16 << 1) + 1] & ~T_FLAG);
      }});
      variant22= {
        tag: 'ok',
        val: rsc15
      };
      break;
    }
    case 1: {
      let variant21;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr17 = dataView(memory1).getUint32(ret + 8, true);
          var len17 = dataView(memory1).getUint32(ret + 12, true);
          var result17 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr17, len17));
          variant21= {
            tag: 'config-parse',
            val: result17
          };
          break;
        }
        case 1: {
          var ptr18 = dataView(memory1).getUint32(ret + 8, true);
          var len18 = dataView(memory1).getUint32(ret + 12, true);
          var result18 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr18, len18));
          variant21= {
            tag: 'connect-failed',
            val: result18
          };
          break;
        }
        case 2: {
          variant21= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr19 = dataView(memory1).getUint32(ret + 8, true);
          var len19 = dataView(memory1).getUint32(ret + 12, true);
          var result19 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr19, len19));
          variant21= {
            tag: 'invalid-key-expr',
            val: result19
          };
          break;
        }
        case 4: {
          var ptr20 = dataView(memory1).getUint32(ret + 8, true);
          var len20 = dataView(memory1).getUint32(ret + 12, true);
          var result20 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr20, len20));
          variant21= {
            tag: 'other',
            val: result20
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant22= {
        tag: 'err',
        val: variant21
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.declare-publisher-with-options"][Instruction::Return]', {
    funcName: '[method]session.declare-publisher-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant22;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionGet;

Session.prototype.get = async function get(arg1, arg2, arg3) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  var variant4 = arg2;
  let variant4_0;
  let variant4_1;
  let variant4_2;
  if (variant4 === null || variant4=== undefined) {
    variant4_0 = 0;
    variant4_1 = 0;
    variant4_2 = 0;
  } else {
    const e = variant4;
    var val3 = e;
    var len3 = val3.byteLength;
    var ptr3 = realloc3(0, 0, 1, len3 * 1);
    var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
    (new Uint8Array(memory1.buffer, ptr3, len3 * 1)).set(src3);
    variant4_0 = 1;
    variant4_1 = ptr3;
    variant4_2 = len3;
  }
  var {mode: v5_0 } = arg3;
  var ptr6 = utf8Encode(v5_0, realloc3, memory1);
  var len6 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get"][Instruction::CallWasm] enter', {
    funcName: '[method]session.get',
    paramCount: 8,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionGet');
  const ret = await session010MethodSessionGet(handle0, ptr2, len2, variant4_0, variant4_1, variant4_2, ptr6, len6);
  endCurrentTask(4);
  let variant14;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle8 = dataView(memory1).getInt32(ret + 4, true);
      var rsc7 = new.target === ReplyStream ? this : Object.create(ReplyStream.prototype);
      Object.defineProperty(rsc7, symbolRscHandle, { writable: true, value: handle8});
      finalizationRegistry16.register(rsc7, handle8, rsc7);
      Object.defineProperty(rsc7, symbolDispose, { writable: true, value: function () {
        finalizationRegistry16.unregister(rsc7);
        rscTableRemove(handleTable16, handle8);
        rsc7[symbolDispose] = emptyFunc;
        rsc7[symbolRscHandle] = undefined;
        exports4['19'](handleTable16[(handle8 << 1) + 1] & ~T_FLAG);
      }});
      variant14= {
        tag: 'ok',
        val: rsc7
      };
      break;
    }
    case 1: {
      let variant13;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant13= {
            tag: 'config-parse',
            val: result9
          };
          break;
        }
        case 1: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant13= {
            tag: 'connect-failed',
            val: result10
          };
          break;
        }
        case 2: {
          variant13= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr11 = dataView(memory1).getUint32(ret + 8, true);
          var len11 = dataView(memory1).getUint32(ret + 12, true);
          var result11 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr11, len11));
          variant13= {
            tag: 'invalid-key-expr',
            val: result11
          };
          break;
        }
        case 4: {
          var ptr12 = dataView(memory1).getUint32(ret + 8, true);
          var len12 = dataView(memory1).getUint32(ret + 12, true);
          var result12 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr12, len12));
          variant13= {
            tag: 'other',
            val: result12
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant14= {
        tag: 'err',
        val: variant13
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get"][Instruction::Return]', {
    funcName: '[method]session.get',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant14;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionGetWithOptions;

Session.prototype.getWithOptions = function getWithOptions(arg1, arg2, arg3, arg4, arg5, arg6, arg7, arg8, arg9, arg10, arg11) {
  var ptr0 = realloc3(0, 0, 8, 104);
  var handle2 = this[symbolRscHandle];
  if (!handle2 || (handleTable23[(handle2 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle1 = handleTable23[(handle2 << 1) + 1] & ~T_FLAG;
  dataView(memory1).setInt32(ptr0 + 0, handle1, true);
  var ptr3 = utf8Encode(arg1, realloc3, memory1);
  var len3 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 8, len3, true);
  dataView(memory1).setUint32(ptr0 + 4, ptr3, true);
  var variant5 = arg2;
  if (variant5 === null || variant5=== undefined) {
    dataView(memory1).setInt8(ptr0 + 12, 0, true);
  } else {
    const e = variant5;
    dataView(memory1).setInt8(ptr0 + 12, 1, true);
    var val4 = e;
    var len4 = val4.byteLength;
    var ptr4 = realloc3(0, 0, 1, len4 * 1);
    var src4 = new Uint8Array(val4.buffer || val4, val4.byteOffset, len4 * 1);
    (new Uint8Array(memory1.buffer, ptr4, len4 * 1)).set(src4);
    dataView(memory1).setUint32(ptr0 + 20, len4, true);
    dataView(memory1).setUint32(ptr0 + 16, ptr4, true);
  }
  var {mode: v6_0 } = arg3;
  var ptr7 = utf8Encode(v6_0, realloc3, memory1);
  var len7 = utf8EncodedLen;
  dataView(memory1).setUint32(ptr0 + 28, len7, true);
  dataView(memory1).setUint32(ptr0 + 24, ptr7, true);
  var variant9 = arg4;
  if (variant9 === null || variant9=== undefined) {
    dataView(memory1).setInt8(ptr0 + 32, 0, true);
  } else {
    const e = variant9;
    dataView(memory1).setInt8(ptr0 + 32, 1, true);
    var val8 = e;
    let enum8;
    switch (val8) {
      case 'best-matching': {
        enum8 = 0;
        break;
      }
      case 'all': {
        enum8 = 1;
        break;
      }
      case 'all-complete': {
        enum8 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val8}" is not one of the cases of query-target`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 33, enum8, true);
  }
  var variant10 = arg5;
  if (variant10 === null || variant10=== undefined) {
    dataView(memory1).setInt8(ptr0 + 40, 0, true);
  } else {
    const e = variant10;
    dataView(memory1).setInt8(ptr0 + 40, 1, true);
    dataView(memory1).setBigInt64(ptr0 + 48, toUint64(e), true);
  }
  var variant12 = arg6;
  if (variant12 === null || variant12=== undefined) {
    dataView(memory1).setInt8(ptr0 + 56, 0, true);
  } else {
    const e = variant12;
    dataView(memory1).setInt8(ptr0 + 56, 1, true);
    var val11 = e;
    var len11 = val11.byteLength;
    var ptr11 = realloc3(0, 0, 1, len11 * 1);
    var src11 = new Uint8Array(val11.buffer || val11, val11.byteOffset, len11 * 1);
    (new Uint8Array(memory1.buffer, ptr11, len11 * 1)).set(src11);
    dataView(memory1).setUint32(ptr0 + 64, len11, true);
    dataView(memory1).setUint32(ptr0 + 60, ptr11, true);
  }
  var variant14 = arg7;
  if (variant14 === null || variant14=== undefined) {
    dataView(memory1).setInt8(ptr0 + 68, 0, true);
  } else {
    const e = variant14;
    dataView(memory1).setInt8(ptr0 + 68, 1, true);
    var val13 = e;
    let enum13;
    switch (val13) {
      case 'real-time': {
        enum13 = 0;
        break;
      }
      case 'interactive-high': {
        enum13 = 1;
        break;
      }
      case 'interactive-low': {
        enum13 = 2;
        break;
      }
      case 'data-high': {
        enum13 = 3;
        break;
      }
      case 'data': {
        enum13 = 4;
        break;
      }
      case 'data-low': {
        enum13 = 5;
        break;
      }
      case 'background': {
        enum13 = 6;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val13}" is not one of the cases of priority`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 69, enum13, true);
  }
  var variant16 = arg8;
  if (variant16 === null || variant16=== undefined) {
    dataView(memory1).setInt8(ptr0 + 72, 0, true);
  } else {
    const e = variant16;
    dataView(memory1).setInt8(ptr0 + 72, 1, true);
    var variant15 = e;
    switch (variant15.tag) {
      case 'block': {
        dataView(memory1).setInt8(ptr0 + 76, 0, true);
        break;
      }
      case 'drop': {
        dataView(memory1).setInt8(ptr0 + 76, 1, true);
        break;
      }
      case 'block-first': {
        const e = variant15.val;
        dataView(memory1).setInt8(ptr0 + 76, 2, true);
        dataView(memory1).setInt32(ptr0 + 80, toUint32(e), true);
        break;
      }
      default: {
        throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant15.tag)}\` (received \`${variant15}\`) specified for \`CongestionControl\``);
      }
    }
  }
  var variant17 = arg9;
  if (variant17 === null || variant17=== undefined) {
    dataView(memory1).setInt8(ptr0 + 84, 0, true);
  } else {
    const e = variant17;
    dataView(memory1).setInt8(ptr0 + 84, 1, true);
    dataView(memory1).setInt8(ptr0 + 85, e ? 1 : 0, true);
  }
  var variant19 = arg10;
  if (variant19 === null || variant19=== undefined) {
    dataView(memory1).setInt8(ptr0 + 88, 0, true);
  } else {
    const e = variant19;
    dataView(memory1).setInt8(ptr0 + 88, 1, true);
    var ptr18 = utf8Encode(e, realloc3, memory1);
    var len18 = utf8EncodedLen;
    dataView(memory1).setUint32(ptr0 + 96, len18, true);
    dataView(memory1).setUint32(ptr0 + 92, ptr18, true);
  }
  var variant21 = arg11;
  if (variant21 === null || variant21=== undefined) {
    dataView(memory1).setInt8(ptr0 + 100, 0, true);
  } else {
    const e = variant21;
    dataView(memory1).setInt8(ptr0 + 100, 1, true);
    var val20 = e;
    let enum20;
    switch (val20) {
      case 'session-local': {
        enum20 = 0;
        break;
      }
      case 'remote': {
        enum20 = 1;
        break;
      }
      case 'any': {
        enum20 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val20}" is not one of the cases of locality`);
      }
    }
    dataView(memory1).setInt8(ptr0 + 101, enum20, true);
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get-with-options"][Instruction::CallWasm] enter', {
    funcName: '[method]session.get-with-options',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionGetWithOptions');
  const ret = session010MethodSessionGetWithOptions(ptr0);
  endCurrentTask(4);
  let variant29;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle23 = dataView(memory1).getInt32(ret + 4, true);
      var rsc22 = new.target === ReplyStream ? this : Object.create(ReplyStream.prototype);
      Object.defineProperty(rsc22, symbolRscHandle, { writable: true, value: handle23});
      finalizationRegistry16.register(rsc22, handle23, rsc22);
      Object.defineProperty(rsc22, symbolDispose, { writable: true, value: function () {
        finalizationRegistry16.unregister(rsc22);
        rscTableRemove(handleTable16, handle23);
        rsc22[symbolDispose] = emptyFunc;
        rsc22[symbolRscHandle] = undefined;
        exports4['19'](handleTable16[(handle23 << 1) + 1] & ~T_FLAG);
      }});
      variant29= {
        tag: 'ok',
        val: rsc22
      };
      break;
    }
    case 1: {
      let variant28;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr24 = dataView(memory1).getUint32(ret + 8, true);
          var len24 = dataView(memory1).getUint32(ret + 12, true);
          var result24 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr24, len24));
          variant28= {
            tag: 'config-parse',
            val: result24
          };
          break;
        }
        case 1: {
          var ptr25 = dataView(memory1).getUint32(ret + 8, true);
          var len25 = dataView(memory1).getUint32(ret + 12, true);
          var result25 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr25, len25));
          variant28= {
            tag: 'connect-failed',
            val: result25
          };
          break;
        }
        case 2: {
          variant28= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr26 = dataView(memory1).getUint32(ret + 8, true);
          var len26 = dataView(memory1).getUint32(ret + 12, true);
          var result26 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr26, len26));
          variant28= {
            tag: 'invalid-key-expr',
            val: result26
          };
          break;
        }
        case 4: {
          var ptr27 = dataView(memory1).getUint32(ret + 8, true);
          var len27 = dataView(memory1).getUint32(ret + 12, true);
          var result27 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr27, len27));
          variant28= {
            tag: 'other',
            val: result27
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant29= {
        tag: 'err',
        val: variant28
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.get-with-options"][Instruction::Return]', {
    funcName: '[method]session.get-with-options',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant29;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionClose;

Session.prototype.close = async function close() {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.close"][Instruction::CallWasm] enter', {
    funcName: '[method]session.close',
    paramCount: 1,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionClose');
  const ret = await session010MethodSessionClose(handle0);
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.close"][Instruction::Return]', {
    funcName: '[method]session.close',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionCloseAsync;

Session.prototype.closeAsync = async function closeAsync(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.close-async"][Instruction::CallWasm] enter', {
    funcName: '[method]session.close-async',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionCloseAsync');
  const ret = await session010MethodSessionCloseAsync(handle0, toUint32(arg1));
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.close-async"][Instruction::Return]', {
    funcName: '[method]session.close-async',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionPump;

Session.prototype.pump = async function pump(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.pump"][Instruction::CallWasm] enter', {
    funcName: '[method]session.pump',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionPump');
  const ret = await session010MethodSessionPump(handle0, toUint32(arg1));
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant7= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.pump"][Instruction::Return]', {
    funcName: '[method]session.pump',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010MethodSessionUpdateConfig;

Session.prototype.updateConfig = function updateConfig(arg1) {
  var handle1 = this[symbolRscHandle];
  if (!handle1 || (handleTable23[(handle1 << 1) + 1] & T_FLAG) === 0) {
    throw new TypeError('Resource error: Not a valid "Session" resource.');
  }
  var handle0 = handleTable23[(handle1 << 1) + 1] & ~T_FLAG;
  var ptr2 = utf8Encode(arg1, realloc3, memory1);
  var len2 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.update-config"][Instruction::CallWasm] enter', {
    funcName: '[method]session.update-config',
    paramCount: 3,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010MethodSessionUpdateConfig');
  const ret = session010MethodSessionUpdateConfig(handle0, ptr2, len2);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      variant8= {
        tag: 'ok',
        val: undefined
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="[method]session.update-config"][Instruction::Return]', {
    funcName: '[method]session.update-config',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
};
let session010Open;

async function open(arg0) {
  var ptr0 = utf8Encode(arg0, realloc3, memory1);
  var len0 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="open"][Instruction::CallWasm] enter', {
    funcName: 'open',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010Open');
  const ret = await session010Open(ptr0, len0);
  endCurrentTask(4);
  let variant8;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var handle2 = dataView(memory1).getInt32(ret + 4, true);
      var rsc1 = new.target === Session ? this : Object.create(Session.prototype);
      Object.defineProperty(rsc1, symbolRscHandle, { writable: true, value: handle2});
      finalizationRegistry23.register(rsc1, handle2, rsc1);
      Object.defineProperty(rsc1, symbolDispose, { writable: true, value: function () {
        finalizationRegistry23.unregister(rsc1);
        rscTableRemove(handleTable23, handle2);
        rsc1[symbolDispose] = emptyFunc;
        rsc1[symbolRscHandle] = undefined;
        exports4['20'](handleTable23[(handle2 << 1) + 1] & ~T_FLAG);
      }});
      variant8= {
        tag: 'ok',
        val: rsc1
      };
      break;
    }
    case 1: {
      let variant7;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant7= {
            tag: 'config-parse',
            val: result3
          };
          break;
        }
        case 1: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant7= {
            tag: 'connect-failed',
            val: result4
          };
          break;
        }
        case 2: {
          variant7= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant7= {
            tag: 'invalid-key-expr',
            val: result5
          };
          break;
        }
        case 4: {
          var ptr6 = dataView(memory1).getUint32(ret + 8, true);
          var len6 = dataView(memory1).getUint32(ret + 12, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          variant7= {
            tag: 'other',
            val: result6
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant8= {
        tag: 'err',
        val: variant7
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="open"][Instruction::Return]', {
    funcName: 'open',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant8;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn4(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
}
let session010Scout;

function scout(arg0, arg1, arg2) {
  var variant1 = arg0;
  let variant1_0;
  let variant1_1;
  if (variant1 === null || variant1=== undefined) {
    variant1_0 = 0;
    variant1_1 = 0;
  } else {
    const e = variant1;
    var val0 = e;
    let enum0;
    switch (val0) {
      case 'router': {
        enum0 = 0;
        break;
      }
      case 'peer': {
        enum0 = 1;
        break;
      }
      case 'client': {
        enum0 = 2;
        break;
      }
      default: {
        if ((e) instanceof Error) {
          console.error(e);
        }
        
        throw new TypeError(`"${val0}" is not one of the cases of what-am-i`);
      }
    }
    variant1_0 = 1;
    variant1_1 = enum0;
  }
  var variant3 = arg1;
  let variant3_0;
  let variant3_1;
  let variant3_2;
  if (variant3 === null || variant3=== undefined) {
    variant3_0 = 0;
    variant3_1 = 0;
    variant3_2 = 0;
  } else {
    const e = variant3;
    var ptr2 = utf8Encode(e, realloc3, memory1);
    var len2 = utf8EncodedLen;
    variant3_0 = 1;
    variant3_1 = ptr2;
    variant3_2 = len2;
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="scout"][Instruction::CallWasm] enter', {
    funcName: 'scout',
    paramCount: 6,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010Scout');
  const ret = session010Scout(variant1_0, variant1_1, variant3_0, variant3_1, variant3_2, toUint64(arg2));
  endCurrentTask(4);
  let variant14;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var len8 = dataView(memory1).getUint32(ret + 8, true);
      var base8 = dataView(memory1).getUint32(ret + 4, true);
      var result8 = [];
      for (let i = 0; i < len8; i++) {
        const base = base8 + i * 20;
        var ptr4 = dataView(memory1).getUint32(base + 0, true);
        var len4 = dataView(memory1).getUint32(base + 4, true);
        var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
        let enum5;
        switch (dataView(memory1).getUint8(base + 8, true)) {
          case 0: {
            enum5 = 'router';
            break;
          }
          case 1: {
            enum5 = 'peer';
            break;
          }
          case 2: {
            enum5 = 'client';
            break;
          }
          default: {
            throw new TypeError('invalid discriminant specified for WhatAmI');
          }
        }
        var len7 = dataView(memory1).getUint32(base + 16, true);
        var base7 = dataView(memory1).getUint32(base + 12, true);
        var result7 = [];
        for (let i = 0; i < len7; i++) {
          const base = base7 + i * 8;
          var ptr6 = dataView(memory1).getUint32(base + 0, true);
          var len6 = dataView(memory1).getUint32(base + 4, true);
          var result6 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr6, len6));
          result7.push(result6);
        }
        result8.push({
          zid: result4,
          whatami: enum5,
          locators: result7,
        });
      }
      variant14= {
        tag: 'ok',
        val: result8
      };
      break;
    }
    case 1: {
      let variant13;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr9 = dataView(memory1).getUint32(ret + 8, true);
          var len9 = dataView(memory1).getUint32(ret + 12, true);
          var result9 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr9, len9));
          variant13= {
            tag: 'config-parse',
            val: result9
          };
          break;
        }
        case 1: {
          var ptr10 = dataView(memory1).getUint32(ret + 8, true);
          var len10 = dataView(memory1).getUint32(ret + 12, true);
          var result10 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr10, len10));
          variant13= {
            tag: 'connect-failed',
            val: result10
          };
          break;
        }
        case 2: {
          variant13= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr11 = dataView(memory1).getUint32(ret + 8, true);
          var len11 = dataView(memory1).getUint32(ret + 12, true);
          var result11 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr11, len11));
          variant13= {
            tag: 'invalid-key-expr',
            val: result11
          };
          break;
        }
        case 4: {
          var ptr12 = dataView(memory1).getUint32(ret + 8, true);
          var len12 = dataView(memory1).getUint32(ret + 12, true);
          var result12 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr12, len12));
          variant13= {
            tag: 'other',
            val: result12
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant14= {
        tag: 'err',
        val: variant13
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="scout"][Instruction::Return]', {
    funcName: 'scout',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant14;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn10(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
}
let session010ZenohGitVersion;

function zenohGitVersion() {
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="zenoh-git-version"][Instruction::CallWasm] enter', {
    funcName: 'zenoh-git-version',
    paramCount: 0,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010ZenohGitVersion');
  const ret = session010ZenohGitVersion();
  endCurrentTask(4);
  var ptr0 = dataView(memory1).getUint32(ret + 0, true);
  var len0 = dataView(memory1).getUint32(ret + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr0, len0));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="zenoh-git-version"][Instruction::Return]', {
    funcName: 'zenoh-git-version',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result0;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
}
let session010ZenohFeatures;

function zenohFeatures() {
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="zenoh-features"][Instruction::CallWasm] enter', {
    funcName: 'zenoh-features',
    paramCount: 0,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010ZenohFeatures');
  const ret = session010ZenohFeatures();
  endCurrentTask(4);
  var ptr0 = dataView(memory1).getUint32(ret + 0, true);
  var len0 = dataView(memory1).getUint32(ret + 4, true);
  var result0 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr0, len0));
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="zenoh-features"][Instruction::Return]', {
    funcName: 'zenoh-features',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = result0;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn2(ret);
  cstate.mayLeave = true;
  return retCopy;
  
}
let session010KeyexprIsValid;

function keyexprIsValid(arg0) {
  var ptr0 = utf8Encode(arg0, realloc3, memory1);
  var len0 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-is-valid"][Instruction::CallWasm] enter', {
    funcName: 'keyexpr-is-valid',
    paramCount: 2,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010KeyexprIsValid');
  const ret = session010KeyexprIsValid(ptr0, len0);
  endCurrentTask(4);
  var bool1 = ret;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-is-valid"][Instruction::Return]', {
    funcName: 'keyexpr-is-valid',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return bool1 == 0 ? false : (bool1 == 1 ? true : throwInvalidBool());
}
let session010KeyexprCanonize;

function keyexprCanonize(arg0) {
  var ptr0 = utf8Encode(arg0, realloc3, memory1);
  var len0 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-canonize"][Instruction::CallWasm] enter', {
    funcName: 'keyexpr-canonize',
    paramCount: 2,
    async: false,
    postReturn: true,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010KeyexprCanonize');
  const ret = session010KeyexprCanonize(ptr0, len0);
  endCurrentTask(4);
  let variant7;
  switch (dataView(memory1).getUint8(ret + 0, true)) {
    case 0: {
      var ptr1 = dataView(memory1).getUint32(ret + 4, true);
      var len1 = dataView(memory1).getUint32(ret + 8, true);
      var result1 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr1, len1));
      variant7= {
        tag: 'ok',
        val: result1
      };
      break;
    }
    case 1: {
      let variant6;
      switch (dataView(memory1).getUint8(ret + 4, true)) {
        case 0: {
          var ptr2 = dataView(memory1).getUint32(ret + 8, true);
          var len2 = dataView(memory1).getUint32(ret + 12, true);
          var result2 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr2, len2));
          variant6= {
            tag: 'config-parse',
            val: result2
          };
          break;
        }
        case 1: {
          var ptr3 = dataView(memory1).getUint32(ret + 8, true);
          var len3 = dataView(memory1).getUint32(ret + 12, true);
          var result3 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr3, len3));
          variant6= {
            tag: 'connect-failed',
            val: result3
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'already-closed',
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory1).getUint32(ret + 8, true);
          var len4 = dataView(memory1).getUint32(ret + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr4, len4));
          variant6= {
            tag: 'invalid-key-expr',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory1).getUint32(ret + 8, true);
          var len5 = dataView(memory1).getUint32(ret + 12, true);
          var result5 = utf8Decoder.decode(new Uint8Array(memory1.buffer, ptr5, len5));
          variant6= {
            tag: 'other',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for SessionError');
        }
      }
      variant7= {
        tag: 'err',
        val: variant6
      };
      break;
    }
    default: {
      throw new TypeError('invalid variant discriminant for expected');
    }
  }
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-canonize"][Instruction::Return]', {
    funcName: 'keyexpr-canonize',
    paramCount: 1,
    async: false,
    postReturn: true
  });
  const retCopy = variant7;
  
  let cstate = getOrCreateAsyncState(4);
  cstate.mayLeave = false;
  postReturn7(ret);
  cstate.mayLeave = true;
  
  
  
  if (typeof retCopy === 'object' && retCopy.tag === 'err') {
    throw new ComponentError(retCopy.val);
  }
  return retCopy.val;
  
}
let session010KeyexprIntersects;

function keyexprIntersects(arg0, arg1) {
  var ptr0 = utf8Encode(arg0, realloc3, memory1);
  var len0 = utf8EncodedLen;
  var ptr1 = utf8Encode(arg1, realloc3, memory1);
  var len1 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-intersects"][Instruction::CallWasm] enter', {
    funcName: 'keyexpr-intersects',
    paramCount: 4,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010KeyexprIntersects');
  const ret = session010KeyexprIntersects(ptr0, len0, ptr1, len1);
  endCurrentTask(4);
  var bool2 = ret;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-intersects"][Instruction::Return]', {
    funcName: 'keyexpr-intersects',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool());
}
let session010KeyexprIncludes;

function keyexprIncludes(arg0, arg1) {
  var ptr0 = utf8Encode(arg0, realloc3, memory1);
  var len0 = utf8EncodedLen;
  var ptr1 = utf8Encode(arg1, realloc3, memory1);
  var len1 = utf8EncodedLen;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-includes"][Instruction::CallWasm] enter', {
    funcName: 'keyexpr-includes',
    paramCount: 4,
    async: false,
    postReturn: false,
  });
  const _wasm_call_currentTaskID = startCurrentTask(4, false, 'session010KeyexprIncludes');
  const ret = session010KeyexprIncludes(ptr0, len0, ptr1, len1);
  endCurrentTask(4);
  var bool2 = ret;
  _debugLog('[iface="zenoh:runtime/session@0.1.0", function="keyexpr-includes"][Instruction::Return]', {
    funcName: 'keyexpr-includes',
    paramCount: 1,
    async: false,
    postReturn: false
  });
  return bool2 == 0 ? false : (bool2 == 1 ? true : throwInvalidBool());
}
function trampoline43() {
  scopeId++;
}
function trampoline45() {
  scopeId--;
  for (const { rid, handle } of resourceCallBorrows) {
    if (handleTables[rid][handle << 1] === scopeId)
    throw new TypeError('borrows not dropped for resource call');
  }
  resourceCallBorrows= [];
}
function trampoline62(from_ptr, len, to_ptr) {
  new Uint8Array(memory1.buffer, to_ptr, len).set(new Uint8Array(memory0.buffer, from_ptr, len));
}

function trampoline63(from_ptr, len, to_ptr) {
  new Uint8Array(memory0.buffer, to_ptr, len).set(new Uint8Array(memory1.buffer, from_ptr, len));
}


const $init = (() => {
  let gen = (function* _initGenerator () {
    const module0 = fetchCompile(new URL('./session.core.wasm', import.meta.url));
    const module1 = fetchCompile(new URL('./session.core2.wasm', import.meta.url));
    const module2 = base64Compile('AGFzbQEAAAABLwhgA39/fwBgAn9/AGAEf39/fwBgAn9/AX9gBH9/f38Bf2ABfwBgAX8AYAN/fn8AAxUUAAEBAgMDBAUFBgEHAQEBAQIBAgYEBQFwARQUB2YVATAAAAExAAEBMgACATMAAwE0AAQBNQAFATYABgE3AAcBOAAIATkACQIxMAAKAjExAAsCMTIADAIxMwANAjE0AA4CMTUADwIxNgAQAjE3ABECMTgAEgIxOQATCCRpbXBvcnRzAQAK/QEUDQAgACABIAJBABEAAAsLACAAIAFBAREBAAsLACAAIAFBAhEBAAsPACAAIAEgAiADQQMRAgALCwAgACABQQQRAwALCwAgACABQQURAwALDwAgACABIAIgA0EGEQQACwkAIABBBxEFAAsJACAAQQgRBQALCQAgAEEJEQYACwsAIAAgAUEKEQEACw0AIAAgASACQQsRBwALCwAgACABQQwRAQALCwAgACABQQ0RAQALCwAgACABQQ4RAQALCwAgACABQQ8RAQALDwAgACABIAIgA0EQEQIACwsAIAAgAUEREQEACw8AIAAgASACIANBEhECAAsJACAAQRMRBgALAC8JcHJvZHVjZXJzAQxwcm9jZXNzZWQtYnkBDXdpdC1jb21wb25lbnQHMC4yMjcuMQCLCQRuYW1lABMSd2l0LWNvbXBvbmVudDpzaGltAe4IFAA6aW5kaXJlY3QtemVub2g6aG9zdC93ZWJzb2NrZXRAMC4xLjAtW3N0YXRpY11zb2NrZXQuY29ubmVjdAE4aW5kaXJlY3QtemVub2g6aG9zdC93ZWJzb2NrZXRAMC4xLjAtW21ldGhvZF1zb2NrZXQuY2xvc2UCN2luZGlyZWN0LXplbm9oOmhvc3Qvd2Vic29ja2V0QDAuMS4wLVttZXRob2Rdc29ja2V0LnJlY3YDN2luZGlyZWN0LXplbm9oOmhvc3Qvd2Vic29ja2V0QDAuMS4wLVttZXRob2Rdc29ja2V0LnNlbmQEKGFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZW52aXJvbl9nZXQFLmFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZW52aXJvbl9zaXplc19nZXQGJWFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZmRfd3JpdGUHJmFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtcHJvY19leGl0CAlkdG9yLWxpbmsJM2luZGlyZWN0LXdhc2k6Y2xpL2Vudmlyb25tZW50QDAuMi4zLWdldC1lbnZpcm9ubWVudAo6aW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLWZpbGVzeXN0ZW0tZXJyb3ItY29kZQtIaW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLVttZXRob2RdZGVzY3JpcHRvci53cml0ZS12aWEtc3RyZWFtDElpbmRpcmVjdC13YXNpOmZpbGVzeXN0ZW0vdHlwZXNAMC4yLjMtW21ldGhvZF1kZXNjcmlwdG9yLmFwcGVuZC12aWEtc3RyZWFtDUBpbmRpcmVjdC13YXNpOmZpbGVzeXN0ZW0vdHlwZXNAMC4yLjMtW21ldGhvZF1kZXNjcmlwdG9yLmdldC10eXBlDjxpbmRpcmVjdC13YXNpOmZpbGVzeXN0ZW0vdHlwZXNAMC4yLjMtW21ldGhvZF1kZXNjcmlwdG9yLnN0YXQPQGluZGlyZWN0LXdhc2k6aW8vc3RyZWFtc0AwLjIuMy1bbWV0aG9kXW91dHB1dC1zdHJlYW0uY2hlY2std3JpdGUQOmluZGlyZWN0LXdhc2k6aW8vc3RyZWFtc0AwLjIuMy1bbWV0aG9kXW91dHB1dC1zdHJlYW0ud3JpdGURQ2luZGlyZWN0LXdhc2k6aW8vc3RyZWFtc0AwLjIuMy1bbWV0aG9kXW91dHB1dC1zdHJlYW0uYmxvY2tpbmctZmx1c2gSTWluZGlyZWN0LXdhc2k6aW8vc3RyZWFtc0AwLjIuMy1bbWV0aG9kXW91dHB1dC1zdHJlYW0uYmxvY2tpbmctd3JpdGUtYW5kLWZsdXNoEzdpbmRpcmVjdC13YXNpOmZpbGVzeXN0ZW0vcHJlb3BlbnNAMC4yLjItZ2V0LWRpcmVjdG9yaWVz');
    const module3 = base64Compile('AGFzbQEAAAABLwhgA39/fwBgAn9/AGAEf39/fwBgAn9/AX9gBH9/f38Bf2ABfwBgAX8AYAN/fn8AAn4VAAEwAAAAATEAAQABMgABAAEzAAIAATQAAwABNQADAAE2AAQAATcABQABOAAFAAE5AAYAAjEwAAEAAjExAAcAAjEyAAEAAjEzAAEAAjE0AAEAAjE1AAEAAjE2AAIAAjE3AAEAAjE4AAIAAjE5AAYACCRpbXBvcnRzAXABFBQJGgEAQQALFAABAgMEBQYHCAkKCwwNDg8QERITAC8JcHJvZHVjZXJzAQxwcm9jZXNzZWQtYnkBDXdpdC1jb21wb25lbnQHMC4yMjcuMQAcBG5hbWUAFRR3aXQtY29tcG9uZW50OmZpeHVwcw');
    const module4 = fetchCompile(new URL('./session.core3.wasm', import.meta.url));
    const module5 = fetchCompile(new URL('./session.core4.wasm', import.meta.url));
    const module6 = base64Compile('AGFzbQEAAAABQQtgA39/fwBgAn9/AGAEf39/fwBgA39/fwBgAn9/AX9gA39+fwF/YAR/f39/AX9gAX8AYAF/AGADf35/AGACfn8AAyYlAAECAQEDBAQEBQYGBwcHBwcHBwcHBwgIAQkJAQEBAQIBAgMKCAQFAXABJSUHuwEmATAAAAExAAEBMgACATMAAwE0AAQBNQAFATYABgE3AAcBOAAIATkACQIxMAAKAjExAAsCMTIADAIxMwANAjE0AA4CMTUADwIxNgAQAjE3ABECMTgAEgIxOQATAjIwABQCMjEAFQIyMgAWAjIzABcCMjQAGAIyNQAZAjI2ABoCMjcAGwIyOAAcAjI5AB0CMzAAHgIzMQAfAjMyACACMzMAIQIzNAAiAjM1ACMCMzYAJAgkaW1wb3J0cwEACsMDJQ0AIAAgASACQQARAAALCwAgACABQQERAQALDwAgACABIAIgA0ECEQIACwsAIAAgAUEDEQEACwsAIAAgAUEEEQEACw0AIAAgASACQQURAwALCwAgACABQQYRBAALCwAgACABQQcRBAALCwAgACABQQgRBAALDQAgACABIAJBCREFAAsPACAAIAEgAiADQQoRBgALDwAgACABIAIgA0ELEQYACwkAIABBDBEHAAsJACAAQQ0RBwALCQAgAEEOEQcACwkAIABBDxEHAAsJACAAQRARBwALCQAgAEEREQcACwkAIABBEhEHAAsJACAAQRMRBwALCQAgAEEUEQcACwkAIABBFREHAAsJACAAQRYRCAALCQAgAEEXEQgACwsAIAAgAUEYEQEACw0AIAAgASACQRkRCQALDQAgACABIAJBGhEJAAsLACAAIAFBGxEBAAsLACAAIAFBHBEBAAsLACAAIAFBHREBAAsLACAAIAFBHhEBAAsPACAAIAEgAiADQR8RAgALCwAgACABQSARAQALDwAgACABIAIgA0EhEQIACw0AIAAgASACQSIRAwALCwAgACABQSMRCgALCQAgAEEkEQgACwAvCXByb2R1Y2VycwEMcHJvY2Vzc2VkLWJ5AQ13aXQtY29tcG9uZW50BzAuMjI3LjEA0A0EbmFtZQATEndpdC1jb21wb25lbnQ6c2hpbQGzDSUAM2luZGlyZWN0LXplbm9oOnJ1bnRpbWUvbGlua0AwLjEuMC1bbWV0aG9kXWxpbmsucmVhZAE0aW5kaXJlY3QtemVub2g6cnVudGltZS9saW5rQDAuMS4wLVttZXRob2RdbGluay5jbG9zZQI0aW5kaXJlY3QtemVub2g6cnVudGltZS9saW5rQDAuMS4wLVttZXRob2RdbGluay53cml0ZQM8aW5kaXJlY3QtemVub2g6cnVudGltZS9saW5rQDAuMS4wLVttZXRob2RdbGluay5sb2NhbC1hZGRyZXNzBD1pbmRpcmVjdC16ZW5vaDpydW50aW1lL2xpbmtAMC4xLjAtW21ldGhvZF1saW5rLnJlbW90ZS1hZGRyZXNzBTFpbmRpcmVjdC16ZW5vaDpydW50aW1lL2xpbmstbmV0d29ya0AwLjEuMC1jb25uZWN0BidhZGFwdC13YXNpX3NuYXBzaG90X3ByZXZpZXcxLXJhbmRvbV9nZXQHKGFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZW52aXJvbl9nZXQILmFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZW52aXJvbl9zaXplc19nZXQJK2FkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtY2xvY2tfdGltZV9nZXQKJWFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtZmRfd3JpdGULKGFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtcG9sbF9vbmVvZmYMJmFkYXB0LXdhc2lfc25hcHNob3RfcHJldmlldzEtcHJvY19leGl0DRVkdG9yLWxpdmVsaW5lc3MtdG9rZW4OFmR0b3ItbWF0Y2hpbmctbGlzdGVuZXIPDmR0b3ItcHVibGlzaGVyEAxkdG9yLXF1ZXJpZXIRCmR0b3ItcXVlcnkSDmR0b3ItcXVlcnlhYmxlExFkdG9yLXJlcGx5LXN0cmVhbRQMZHRvci1zZXNzaW9uFRFkdG9yLXN1YnNjcmlwdGlvbhYzaW5kaXJlY3Qtd2FzaTpjbGkvZW52aXJvbm1lbnRAMC4yLjMtZ2V0LWVudmlyb25tZW50FylpbmRpcmVjdC13YXNpOmNsb2Nrcy93YWxsLWNsb2NrQDAuMi4zLW5vdxg6aW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLWZpbGVzeXN0ZW0tZXJyb3ItY29kZRlHaW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLVttZXRob2RdZGVzY3JpcHRvci5yZWFkLXZpYS1zdHJlYW0aSGluZGlyZWN0LXdhc2k6ZmlsZXN5c3RlbS90eXBlc0AwLjIuMy1bbWV0aG9kXWRlc2NyaXB0b3Iud3JpdGUtdmlhLXN0cmVhbRtJaW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLVttZXRob2RdZGVzY3JpcHRvci5hcHBlbmQtdmlhLXN0cmVhbRxAaW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLVttZXRob2RdZGVzY3JpcHRvci5nZXQtdHlwZR08aW5kaXJlY3Qtd2FzaTpmaWxlc3lzdGVtL3R5cGVzQDAuMi4zLVttZXRob2RdZGVzY3JpcHRvci5zdGF0HkBpbmRpcmVjdC13YXNpOmlvL3N0cmVhbXNAMC4yLjMtW21ldGhvZF1vdXRwdXQtc3RyZWFtLmNoZWNrLXdyaXRlHzppbmRpcmVjdC13YXNpOmlvL3N0cmVhbXNAMC4yLjMtW21ldGhvZF1vdXRwdXQtc3RyZWFtLndyaXRlIENpbmRpcmVjdC13YXNpOmlvL3N0cmVhbXNAMC4yLjMtW21ldGhvZF1vdXRwdXQtc3RyZWFtLmJsb2NraW5nLWZsdXNoIU1pbmRpcmVjdC13YXNpOmlvL3N0cmVhbXNAMC4yLjMtW21ldGhvZF1vdXRwdXQtc3RyZWFtLmJsb2NraW5nLXdyaXRlLWFuZC1mbHVzaCIgaW5kaXJlY3Qtd2FzaTppby9wb2xsQDAuMi4zLXBvbGwjMmluZGlyZWN0LXdhc2k6cmFuZG9tL3JhbmRvbUAwLjIuMy1nZXQtcmFuZG9tLWJ5dGVzJDdpbmRpcmVjdC13YXNpOmZpbGVzeXN0ZW0vcHJlb3BlbnNAMC4yLjItZ2V0LWRpcmVjdG9yaWVz');
    const module7 = base64Compile('AGFzbQEAAAABQQtgA39/fwBgAn9/AGAEf39/fwBgA39/fwBgAn9/AX9gA39+fwF/YAR/f39/AX9gAX8AYAF/AGADf35/AGACfn8AAuQBJgABMAAAAAExAAEAATIAAgABMwABAAE0AAEAATUAAwABNgAEAAE3AAQAATgABAABOQAFAAIxMAAGAAIxMQAGAAIxMgAHAAIxMwAHAAIxNAAHAAIxNQAHAAIxNgAHAAIxNwAHAAIxOAAHAAIxOQAHAAIyMAAHAAIyMQAHAAIyMgAIAAIyMwAIAAIyNAABAAIyNQAJAAIyNgAJAAIyNwABAAIyOAABAAIyOQABAAIzMAABAAIzMQACAAIzMgABAAIzMwACAAIzNAADAAIzNQAKAAIzNgAIAAgkaW1wb3J0cwFwASUlCSsBAEEACyUAAQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkAC8JcHJvZHVjZXJzAQxwcm9jZXNzZWQtYnkBDXdpdC1jb21wb25lbnQHMC4yMjcuMQAcBG5hbWUAFRR3aXQtY29tcG9uZW50OmZpeHVwcw');
    const module8 = base64Compile('AGFzbQEAAAABEANgAX8Bf2AAAGADf39/AX8CowEIBWZsYWdzCWluc3RhbmNlMQN/AQVmbGFncwlpbnN0YW5jZTQDfwEGY2FsbGVlCGFkYXB0ZXIwAAAIcmVzb3VyY2UKZW50ZXItY2FsbAABCHJlc291cmNlD3RyYW5zZmVyLWJvcnJvdwACCHJlc291cmNlCWV4aXQtY2FsbAABBmNhbGxlZQhhZGFwdGVyMQAABmNhbGxlZQhhZGFwdGVyMgAAAwQDAAAAByIDCGFkYXB0ZXIwAAYIYWRhcHRlcjEABwhhZGFwdGVyMgAICpsCA1kBAX8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQASMAQX5xJAAgAEEYQQcQAiMAQQFyJAAQACEBIwFBfnEkASABQf//A3EjAUEBciQBIwBBAnIkABADC18BAn8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQASMAQX5xJAAgAEEYQQcQAiMAQQFyJAAQBCEBIwFBfnEkASABIgJBAksEQAALIAIjAUEBciQBIwBBAnIkABADC18BAn8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQASMAQX5xJAAgAEEYQQcQAiMAQQFyJAAQBSEBIwFBfnEkASABIgJBAksEQAALIAIjAUEBciQBIwBBAnIkABADCw');
    const module9 = base64Compile('AGFzbQEAAAABSg1gBH9/f38Bf2ACf38Bf2ABfwBgA39/fwBgAABgA39/fwF/YAF/AX9gAn9/AGAEf39/fwBgA39/fwBgAAF/YAN/f38AYAJ/fwF/ApUEGAVmbGFncwlpbnN0YW5jZTEDfwEGbWVtb3J5Am0wAgAABWZsYWdzCWluc3RhbmNlNAN/AQdyZWFsbG9jAmYwAAAGY2FsbGVlCGFkYXB0ZXIzAAELcG9zdF9yZXR1cm4IYWRhcHRlcjMAAghyZXNvdXJjZQplbnRlci1jYWxsAAQIcmVzb3VyY2UPdHJhbnNmZXItYm9ycm93AAUJdHJhbnNjb2RlG3V0ZjgtdG8tdXRmOCAobWVtMCA9PiBtZW0xKQADCHJlc291cmNlCWV4aXQtY2FsbAAEBmNhbGxlZQhhZGFwdGVyNAAGC3Bvc3RfcmV0dXJuCGFkYXB0ZXI0AAIHcmVhbGxvYwJmOQAABmNhbGxlZQhhZGFwdGVyNQAFBmNhbGxlZQhhZGFwdGVyNgAGC3Bvc3RfcmV0dXJuCGFkYXB0ZXI2AAIGY2FsbGVlCGFkYXB0ZXI3AAYGY2FsbGVlCGFkYXB0ZXI4AAEJdHJhbnNjb2RlG3V0ZjgtdG8tdXRmOCAobWVtMSA9PiBtZW0wKQADCHJlc291cmNlDHRyYW5zZmVyLW93bgAFCGF1Z21lbnRzDm1lbTEgSTMyU3RvcmU4AAkIYXVnbWVudHMPbWVtMSBNZW1vcnlTaXplAAoIYXVnbWVudHMNbWVtMSBJMzJTdG9yZQALCGF1Z21lbnRzDm1lbTEgSTMyTG9hZDhVAAwDBwYDBwgHBwMHQwYIYWRhcHRlcjMAFQhhZGFwdGVyNAAWCGFkYXB0ZXI1ABcIYWRhcHRlcjYAGAhhZGFwdGVyNwAZCGFkYXB0ZXI4ABoKihQGxwQBB38jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQAyMAQX5xJAAgAEEYQQcQBCABIwBBAXIkABABIQMjAUF+cSQBIANBA3EEQAALIAJBA3EEQAALAkACQAJAAkAgAy0AAA4CAQIACwALIAJBAEEAEBEgAygCBCADKAIIIQQhBSAEIQYgBiEHQQBBAEEBIAcQACEIAkACQD8ArUIQhiAFrSAGrXxaDQELAAsCQAJAEBKtQhCGIAitIAetfFoNAQsACwJAIAQiB0UNACAFIQYgCCEJA0AgCSAGLQAAQQAQESAGQQFqIQYgCUEBaiEJIAdBf2oiBw0ACwsgAiAIQQQQEyACIARBCBATDAELIAJBAUEAEBECQAJAAkACQAJAIAMtAAQOAwECAwALAAsgAkEAQQQQEQwCCyACQQFBBBARIAMoAgggAygCDCEIIQUgCEGAgICAeE8EQAALIAgiBCEHQQBBAEEBIAcQACEGAkACQD8ArUIQhiAFrSAIrXxaDQELAAsCQAJAEBKtQhCGIAatIAetfFoNAQsACyAFIAggBhAFIAIgBkEIEBMgAiAEQQwQEwwBCyACQQJBBBARIAMoAgggAygCDCEEIQYgBEGAgICAeE8EQAALIAQiCCEFQQBBAEEBIAUQACEHAkACQD8ArUIQhiAGrSAErXxaDQELAAsCQAJAEBKtQhCGIAetIAWtfFoNAQsACyAGIAQgBxAFIAIgB0EIEBMgAiAIQQwQEwsLIwFBAXIkASADEAIjAEECciQAEAYLrgMBBn8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQAyMAQX5xJAAgAEEYQQcQBCMAQQFyJAAQByECIwFBfnEkASACQQNxBEAACyABQQNxBEAACwJAAkACQAJAIAItAAAOAgECAAsACyABQQBBABARDAELIAFBAUEAEBECQAJAAkACQAJAIAItAAQOAwECAwALAAsgAUEAQQQQEQwCCyABQQFBBBARIAIoAgggAigCDCEDIQQgA0GAgICAeE8EQAALIAMiBSEGQQBBAEEBIAYQACEHAkACQD8ArUIQhiAErSADrXxaDQELAAsCQAJAEBKtQhCGIAetIAatfFoNAQsACyAEIAMgBxAFIAEgB0EIEBMgASAFQQwQEwwBCyABQQJBBBARIAIoAgggAigCDCEFIQcgBUGAgICAeE8EQAALIAUiAyEEQQBBAEEBIAQQACEGAkACQD8ArUIQhiAHrSAFrXxaDQELAAsCQAJAEBKtQhCGIAatIAStfFoNAQsACyAHIAUgBhAFIAEgBkEIEBMgASADQQwQEwsLIwFBAXIkASACEAgjAEECciQAEAYLvgQBBn8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQAyMAQX5xJAAgAEEYQQcQBCABIAIhBCEFIAQhBiAGIQdBAEEAQQEgBxAJIQgCQAJAEBKtQhCGIAWtIAatfFoNAQsACwJAAkA/AK1CEIYgCK0gB618Wg0BCwALAkAgBCIHRQ0AIAUhBiAIIQkDQCAJIAZBABAUOgAAIAZBAWohBiAJQQFqIQkgB0F/aiIHDQALCyAIIAQjAEEBciQAEAohCCMBQX5xJAEgCEEDcQRAAAsgA0EDcQRAAAsCQAJAAkACQCAILQAADgIBAgALAAsgA0EAQQAQESADIAgoAgRBBBATDAELIANBAUEAEBECQAJAAkACQAJAIAgtAAQOAwECAwALAAsgA0EAQQQQEQwCCyADQQFBBBARIAgoAgggCCgCDCEFIQQgBUGAgICAeE8EQAALIAUiByEGQQBBAEEBIAYQACEJAkACQD8ArUIQhiAErSAFrXxaDQELAAsCQAJAEBKtQhCGIAmtIAatfFoNAQsACyAEIAUgCRAFIAMgCUEIEBMgAyAHQQwQEwwBCyADQQJBBBARIAgoAgggCCgCDCEHIQkgB0GAgICAeE8EQAALIAciBSEEQQBBAEEBIAQQACEGAkACQD8ArUIQhiAJrSAHrXxaDQELAAsCQAJAEBKtQhCGIAatIAStfFoNAQsACyAJIAcgBhAFIAMgBkEIEBMgAyAFQQwQEwsLIwFBAXIkASAIEAgjAEECciQAEAYL2wEBBn8jAUEBcUUEQAALIwBBAnFFBEAACyMAQX1xJAAQAyMAQX5xJAAgAEEYQQcQBCMAQQFyJAAQCyECIwFBfnEkASACQQNxBEAACyABQQNxBEAACyACKAIAIAIoAgQhAyEEIANBgICAgHhPBEAACyADIgUhBkEAQQBBASAGEAAhBwJAAkA/AK1CEIYgBK0gA618Wg0BCwALAkACQBASrUIQhiAHrSAGrXxaDQELAAsgBCADIAcQBSABIAdBABATIAEgBUEEEBMjAUEBciQBIAIQDCMAQQJyJAAQBgvbAQEGfyMBQQFxRQRAAAsjAEECcUUEQAALIwBBfXEkABADIwBBfnEkACAAQRhBBxAEIwBBAXIkABANIQIjAUF+cSQBIAJBA3EEQAALIAFBA3EEQAALIAIoAgAgAigCBCEDIQQgA0GAgICAeE8EQAALIAMiBSEGQQBBAEEBIAYQACEHAkACQD8ArUIQhiAErSADrXxaDQELAAsCQAJAEBKtQhCGIAetIAatfFoNAQsACyAEIAMgBxAFIAEgB0EAEBMgASAFQQQQEyMBQQFyJAEgAhAMIwBBAnIkABAGC5QEAQZ/IwFBAXFFBEAACyMAQQJxRQRAAAsjAEF9cSQAIwBBfnEkACAAIAEhAyEEIANBgICAgHhPBEAACyADIgUhBkEAQQBBASAGEAkhBwJAAkAQEq1CEIYgBK0gA618Wg0BCwALAkACQD8ArUIQhiAHrSAGrXxaDQELAAsgBCADIAcQDyAHIAUjAEEBciQAEA4hBSMBQX5xJAEgBUEDcQRAAAsgAkEDcQRAAAsCQAJAAkACQCAFLQAADgIBAgALAAsgAkEAQQAQESACIAUoAgRBB0EYEBBBBBATDAELIAJBAUEAEBECQAJAAkACQAJAIAUtAAQOAwECAwALAAsgAkEAQQQQEQwCCyACQQFBBBARIAUoAgggBSgCDCEHIQMgB0GAgICAeE8EQAALIAciBCEGQQBBAEEBIAYQACEIAkACQD8ArUIQhiADrSAHrXxaDQELAAsCQAJAEBKtQhCGIAitIAatfFoNAQsACyADIAcgCBAFIAIgCEEIEBMgAiAEQQwQEwwBCyACQQJBBBARIAUoAgggBSgCDCEEIQggBEGAgICAeE8EQAALIAQiByEDQQBBAEEBIAMQACEGAkACQD8ArUIQhiAIrSAErXxaDQELAAsCQAJAEBKtQhCGIAatIAOtfFoNAQsACyAIIAQgBhAFIAIgBkEIEBMgAiAHQQwQEwsLIwFBAXIkASAFEAgjAEECciQACw');
    const instanceFlags1 = new WebAssembly.Global({ value: "i32", mutable: true }, 3);
    const instanceFlags4 = new WebAssembly.Global({ value: "i32", mutable: true }, 3);
    ({ exports: exports0 } = yield instantiateCore(yield module2));
    ({ exports: exports1 } = yield instantiateCore(yield module0, {
      '[export]zenoh:runtime/link@0.1.0': {
        '[resource-drop]link': trampoline1,
        '[resource-new]link': trampoline0,
      },
      wasi_snapshot_preview1: {
        environ_get: exports0['4'],
        environ_sizes_get: exports0['5'],
        fd_write: exports0['6'],
        proc_exit: exports0['7'],
      },
      'zenoh:host/websocket@0.1.0': {
        '[method]socket.close': exports0['1'],
        '[method]socket.recv': exports0['2'],
        '[method]socket.send': exports0['3'],
        '[resource-drop]socket': trampoline2,
        '[static]socket.connect': exports0['0'],
      },
    }));
    ({ exports: exports2 } = yield instantiateCore(yield module1, {
      __main_module__: {
        cabi_realloc: exports1.cabi_realloc,
      },
      env: {
        memory: exports1.memory,
      },
      'wasi:cli/environment@0.2.3': {
        'get-environment': exports0['9'],
      },
      'wasi:cli/exit@0.2.3': {
        exit: trampoline10,
      },
      'wasi:cli/stderr@0.2.3': {
        'get-stderr': trampoline7,
      },
      'wasi:cli/stdin@0.2.3': {
        'get-stdin': trampoline8,
      },
      'wasi:cli/stdout@0.2.3': {
        'get-stdout': trampoline9,
      },
      'wasi:filesystem/preopens@0.2.2': {
        'get-directories': exports0['19'],
      },
      'wasi:filesystem/types@0.2.3': {
        '[method]descriptor.append-via-stream': exports0['12'],
        '[method]descriptor.get-type': exports0['13'],
        '[method]descriptor.stat': exports0['14'],
        '[method]descriptor.write-via-stream': exports0['11'],
        '[resource-drop]descriptor': trampoline3,
        'filesystem-error-code': exports0['10'],
      },
      'wasi:io/error@0.2.3': {
        '[resource-drop]error': trampoline5,
      },
      'wasi:io/streams@0.2.3': {
        '[method]output-stream.blocking-flush': exports0['17'],
        '[method]output-stream.blocking-write-and-flush': exports0['18'],
        '[method]output-stream.check-write': exports0['15'],
        '[method]output-stream.write': exports0['16'],
        '[resource-drop]input-stream': trampoline6,
        '[resource-drop]output-stream': trampoline4,
      },
    }));
    memory0 = exports1.memory;
    realloc0 = exports1.cabi_realloc;
    realloc1 = exports2.cabi_import_realloc;
    ({ exports: exports3 } = yield instantiateCore(yield module3, {
      '': {
        $imports: exports0.$imports,
        '0': trampoline11,
        '1': trampoline12,
        '10': trampoline16,
        '11': trampoline17,
        '12': trampoline18,
        '13': trampoline19,
        '14': trampoline20,
        '15': trampoline21,
        '16': trampoline22,
        '17': trampoline23,
        '18': trampoline24,
        '19': trampoline25,
        '2': trampoline13,
        '3': trampoline14,
        '4': exports2.environ_get,
        '5': exports2.environ_sizes_get,
        '6': exports2.fd_write,
        '7': exports2.proc_exit,
        '8': exports1['zenoh:runtime/link@0.1.0#[dtor]link'],
        '9': trampoline15,
      },
    }));
    ({ exports: exports4 } = yield instantiateCore(yield module6));
    ({ exports: exports5 } = yield instantiateCore(yield module8, {
      callee: {
        adapter0: exports1['zenoh:runtime/link@0.1.0#[method]link.mtu'],
        adapter1: exports1['zenoh:runtime/link@0.1.0#[method]link.reliability'],
        adapter2: exports1['zenoh:runtime/link@0.1.0#[method]link.framing'],
      },
      flags: {
        instance1: instanceFlags1,
        instance4: instanceFlags4,
      },
      resource: {
        'enter-call': trampoline43,
        'exit-call': trampoline45,
        'transfer-borrow': trampoline44,
      },
    }));
    ({ exports: exports6 } = yield instantiateCore(yield module4, {
      '[export]zenoh:runtime/session@0.1.0': {
        '[resource-drop]liveliness-token': trampoline42,
        '[resource-drop]matching-listener': trampoline32,
        '[resource-drop]publisher': trampoline33,
        '[resource-drop]querier': trampoline40,
        '[resource-drop]query': trampoline38,
        '[resource-drop]queryable': trampoline34,
        '[resource-drop]reply-stream': trampoline30,
        '[resource-drop]session': trampoline47,
        '[resource-drop]subscription': trampoline31,
        '[resource-new]liveliness-token': trampoline41,
        '[resource-new]matching-listener': trampoline28,
        '[resource-new]publisher': trampoline35,
        '[resource-new]querier': trampoline39,
        '[resource-new]query': trampoline37,
        '[resource-new]queryable': trampoline36,
        '[resource-new]reply-stream': trampoline27,
        '[resource-new]session': trampoline46,
        '[resource-new]subscription': trampoline26,
      },
      wasi_snapshot_preview1: {
        clock_time_get: exports4['9'],
        environ_get: exports4['7'],
        environ_sizes_get: exports4['8'],
        fd_write: exports4['10'],
        poll_oneoff: exports4['11'],
        proc_exit: exports4['12'],
        random_get: exports4['6'],
      },
      'zenoh:runtime/link-network@0.1.0': {
        connect: exports4['5'],
      },
      'zenoh:runtime/link@0.1.0': {
        '[method]link.close': exports4['1'],
        '[method]link.framing': exports5.adapter2,
        '[method]link.local-address': exports4['3'],
        '[method]link.mtu': exports5.adapter0,
        '[method]link.read': exports4['0'],
        '[method]link.reliability': exports5.adapter1,
        '[method]link.remote-address': exports4['4'],
        '[method]link.write': exports4['2'],
        '[resource-drop]link': trampoline29,
      },
    }));
    ({ exports: exports7 } = yield instantiateCore(yield module5, {
      __main_module__: {
        cabi_realloc: exports6.cabi_realloc,
      },
      env: {
        memory: exports6.memory,
      },
      'wasi:cli/environment@0.2.3': {
        'get-environment': exports4['22'],
      },
      'wasi:cli/exit@0.2.3': {
        exit: trampoline61,
      },
      'wasi:cli/stderr@0.2.3': {
        'get-stderr': trampoline58,
      },
      'wasi:cli/stdin@0.2.3': {
        'get-stdin': trampoline59,
      },
      'wasi:cli/stdout@0.2.3': {
        'get-stdout': trampoline60,
      },
      'wasi:clocks/monotonic-clock@0.2.3': {
        now: trampoline48,
        'subscribe-duration': trampoline55,
        'subscribe-instant': trampoline56,
      },
      'wasi:clocks/wall-clock@0.2.3': {
        now: exports4['23'],
      },
      'wasi:filesystem/preopens@0.2.2': {
        'get-directories': exports4['36'],
      },
      'wasi:filesystem/types@0.2.3': {
        '[method]descriptor.append-via-stream': exports4['27'],
        '[method]descriptor.get-type': exports4['28'],
        '[method]descriptor.read-via-stream': exports4['25'],
        '[method]descriptor.stat': exports4['29'],
        '[method]descriptor.write-via-stream': exports4['26'],
        '[resource-drop]descriptor': trampoline49,
        'filesystem-error-code': exports4['24'],
      },
      'wasi:io/error@0.2.3': {
        '[resource-drop]error': trampoline51,
      },
      'wasi:io/poll@0.2.3': {
        '[resource-drop]pollable': trampoline57,
        poll: exports4['34'],
      },
      'wasi:io/streams@0.2.3': {
        '[method]input-stream.subscribe': trampoline53,
        '[method]output-stream.blocking-flush': exports4['32'],
        '[method]output-stream.blocking-write-and-flush': exports4['33'],
        '[method]output-stream.check-write': exports4['30'],
        '[method]output-stream.subscribe': trampoline54,
        '[method]output-stream.write': exports4['31'],
        '[resource-drop]input-stream': trampoline52,
        '[resource-drop]output-stream': trampoline50,
      },
      'wasi:random/random@0.2.3': {
        'get-random-bytes': exports4['35'],
      },
    }));
    memory1 = exports6.memory;
    ({ exports: exports8 } = yield instantiateCore(yield module9, {
      augments: {
        'mem1 I32Load8U': (ptr, off) => new DataView(exports6.memory.buffer).getUint8(ptr + off, true),
        'mem1 I32Store': (ptr, val, offset) => {
          new DataView(exports6.memory.buffer).setInt32(ptr + offset, val, true);
        },
        'mem1 I32Store8': (ptr, val, offset) => {
          new DataView(exports6.memory.buffer).setInt8(ptr + offset, val, true);
        },
        'mem1 MemorySize': ptr => exports6.memory.buffer.byteLength / 65536,
      },
      callee: {
        adapter3: exports1['zenoh:runtime/link@0.1.0#[method]link.read'],
        adapter4: exports1['zenoh:runtime/link@0.1.0#[method]link.close'],
        adapter5: exports1['zenoh:runtime/link@0.1.0#[method]link.write'],
        adapter6: exports1['zenoh:runtime/link@0.1.0#[method]link.local-address'],
        adapter7: exports1['zenoh:runtime/link@0.1.0#[method]link.remote-address'],
        adapter8: exports1['zenoh:runtime/link-network@0.1.0#connect'],
      },
      flags: {
        instance1: instanceFlags1,
        instance4: instanceFlags4,
      },
      memory: {
        m0: exports1.memory,
      },
      post_return: {
        adapter3: exports1['cabi_post_zenoh:runtime/link@0.1.0#[method]link.read'],
        adapter4: exports1['cabi_post_zenoh:runtime/link-network@0.1.0#connect'],
        adapter6: exports1['cabi_post_zenoh:runtime/link@0.1.0#[method]link.local-address'],
      },
      realloc: {
        f0: exports6.cabi_realloc,
        f9: exports1.cabi_realloc,
      },
      resource: {
        'enter-call': trampoline43,
        'exit-call': trampoline45,
        'transfer-borrow': trampoline44,
        'transfer-own': trampoline64,
      },
      transcode: {
        'utf8-to-utf8 (mem0 => mem1)': trampoline62,
        'utf8-to-utf8 (mem1 => mem0)': trampoline63,
      },
    }));
    realloc2 = exports7.cabi_import_realloc;
    ({ exports: exports9 } = yield instantiateCore(yield module7, {
      '': {
        $imports: exports4.$imports,
        '0': exports8.adapter3,
        '1': exports8.adapter4,
        '10': exports7.fd_write,
        '11': exports7.poll_oneoff,
        '12': exports7.proc_exit,
        '13': exports6['zenoh:runtime/session@0.1.0#[dtor]liveliness-token'],
        '14': exports6['zenoh:runtime/session@0.1.0#[dtor]matching-listener'],
        '15': exports6['zenoh:runtime/session@0.1.0#[dtor]publisher'],
        '16': exports6['zenoh:runtime/session@0.1.0#[dtor]querier'],
        '17': exports6['zenoh:runtime/session@0.1.0#[dtor]query'],
        '18': exports6['zenoh:runtime/session@0.1.0#[dtor]queryable'],
        '19': exports6['zenoh:runtime/session@0.1.0#[dtor]reply-stream'],
        '2': exports8.adapter5,
        '20': exports6['zenoh:runtime/session@0.1.0#[dtor]session'],
        '21': exports6['zenoh:runtime/session@0.1.0#[dtor]subscription'],
        '22': trampoline65,
        '23': trampoline66,
        '24': trampoline67,
        '25': trampoline68,
        '26': trampoline69,
        '27': trampoline70,
        '28': trampoline71,
        '29': trampoline72,
        '3': exports8.adapter6,
        '30': trampoline73,
        '31': trampoline74,
        '32': trampoline75,
        '33': trampoline76,
        '34': trampoline77,
        '35': trampoline78,
        '36': trampoline79,
        '4': exports8.adapter7,
        '5': exports8.adapter8,
        '6': exports7.random_get,
        '7': exports7.environ_get,
        '8': exports7.environ_sizes_get,
        '9': exports7.clock_time_get,
      },
    }));
    postReturn0 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]subscription.next-sample'];
    postReturn1 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]subscription.next-sample-batch'];
    postReturn2 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]publisher.id'];
    postReturn3 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]query.encoding'];
    realloc3 = exports6.cabi_realloc;
    postReturn4 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]publisher.declare-matching-listener'];
    postReturn5 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]reply-stream.next-reply'];
    postReturn6 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]session.new-timestamp'];
    postReturn7 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]session.declare-keyexpr'];
    postReturn8 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]session.info'];
    postReturn9 = exports6['cabi_post_zenoh:runtime/session@0.1.0#[method]session.put-stats'];
    postReturn10 = exports6['cabi_post_zenoh:runtime/session@0.1.0#scout'];
    session010MethodSubscriptionNextSample = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]subscription.next-sample']);
    session010MethodSubscriptionNextSampleBatch = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]subscription.next-sample-batch']);
    session010MethodSubscriptionClose = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]subscription.close']);
    session010MethodQueryKeyExpr = exports6['zenoh:runtime/session@0.1.0#[method]query.key-expr'];
    session010MethodQueryParameters = exports6['zenoh:runtime/session@0.1.0#[method]query.parameters'];
    session010MethodQueryPayload = exports6['zenoh:runtime/session@0.1.0#[method]query.payload'];
    session010MethodQueryEncoding = exports6['zenoh:runtime/session@0.1.0#[method]query.encoding'];
    session010MethodQueryReply = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]query.reply']);
    session010MethodQueryReplyWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]query.reply-with-options'];
    session010MethodQueryReplyDel = exports6['zenoh:runtime/session@0.1.0#[method]query.reply-del'];
    session010MethodQueryReplyError = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]query.reply-error']);
    session010MethodQueryReplyErrorWithEncoding = exports6['zenoh:runtime/session@0.1.0#[method]query.reply-error-with-encoding'];
    session010MethodQueryFinish = exports6['zenoh:runtime/session@0.1.0#[method]query.finish'];
    session010MethodQueryableNextQuery = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]queryable.next-query']);
    session010MethodQueryableClose = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]queryable.close']);
    session010MethodReplyStreamNextReply = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]reply-stream.next-reply']);
    session010MethodReplyStreamClose = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]reply-stream.close']);
    session010MethodMatchingListenerNextStatus = exports6['zenoh:runtime/session@0.1.0#[method]matching-listener.next-status'];
    session010MethodMatchingListenerUndeclare = exports6['zenoh:runtime/session@0.1.0#[method]matching-listener.undeclare'];
    session010MethodQuerierKeyExpr = exports6['zenoh:runtime/session@0.1.0#[method]querier.key-expr'];
    session010MethodQuerierId = exports6['zenoh:runtime/session@0.1.0#[method]querier.id'];
    session010MethodQuerierGet = exports6['zenoh:runtime/session@0.1.0#[method]querier.get'];
    session010MethodQuerierMatchingStatus = exports6['zenoh:runtime/session@0.1.0#[method]querier.matching-status'];
    session010MethodQuerierDeclareMatchingListener = exports6['zenoh:runtime/session@0.1.0#[method]querier.declare-matching-listener'];
    session010MethodQuerierUndeclare = exports6['zenoh:runtime/session@0.1.0#[method]querier.undeclare'];
    session010MethodLivelinessTokenUndeclare = exports6['zenoh:runtime/session@0.1.0#[method]liveliness-token.undeclare'];
    session010MethodPublisherKeyExpr = exports6['zenoh:runtime/session@0.1.0#[method]publisher.key-expr'];
    session010MethodPublisherId = exports6['zenoh:runtime/session@0.1.0#[method]publisher.id'];
    session010MethodPublisherPut = exports6['zenoh:runtime/session@0.1.0#[method]publisher.put'];
    session010MethodPublisherPutWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]publisher.put-with-options'];
    session010MethodPublisherDelete = exports6['zenoh:runtime/session@0.1.0#[method]publisher.delete'];
    session010MethodPublisherDeleteWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]publisher.delete-with-options'];
    session010MethodPublisherMatchingStatus = exports6['zenoh:runtime/session@0.1.0#[method]publisher.matching-status'];
    session010MethodPublisherDeclareMatchingListener = exports6['zenoh:runtime/session@0.1.0#[method]publisher.declare-matching-listener'];
    session010MethodPublisherUndeclare = exports6['zenoh:runtime/session@0.1.0#[method]publisher.undeclare'];
    session010MethodSessionPut = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.put']);
    session010MethodSessionNewTimestamp = exports6['zenoh:runtime/session@0.1.0#[method]session.new-timestamp'];
    session010MethodSessionZid = exports6['zenoh:runtime/session@0.1.0#[method]session.zid'];
    session010MethodSessionIsClosed = exports6['zenoh:runtime/session@0.1.0#[method]session.is-closed'];
    session010MethodSessionDeclareKeyexpr = exports6['zenoh:runtime/session@0.1.0#[method]session.declare-keyexpr'];
    session010MethodSessionGetConfig = exports6['zenoh:runtime/session@0.1.0#[method]session.get-config'];
    session010MethodSessionInfo = exports6['zenoh:runtime/session@0.1.0#[method]session.info'];
    session010MethodSessionDelete = exports6['zenoh:runtime/session@0.1.0#[method]session.delete'];
    session010MethodSessionPutWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]session.put-with-options'];
    session010MethodSessionPutStats = exports6['zenoh:runtime/session@0.1.0#[method]session.put-stats'];
    session010MethodSessionResetPutStats = exports6['zenoh:runtime/session@0.1.0#[method]session.reset-put-stats'];
    session010MethodSessionResetPutStatsAtEpoch = exports6['zenoh:runtime/session@0.1.0#[method]session.reset-put-stats-at-epoch'];
    session010MethodSessionSubscribe = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.subscribe']);
    session010MethodSessionSubscribeWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]session.subscribe-with-options'];
    session010MethodSessionDeclareQueryable = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.declare-queryable']);
    session010MethodSessionDeclareQueryableWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]session.declare-queryable-with-options'];
    session010MethodSessionDeclareQuerier = exports6['zenoh:runtime/session@0.1.0#[method]session.declare-querier'];
    session010MethodSessionLivelinessDeclareToken = exports6['zenoh:runtime/session@0.1.0#[method]session.liveliness-declare-token'];
    session010MethodSessionLivelinessDeclareSubscriber = exports6['zenoh:runtime/session@0.1.0#[method]session.liveliness-declare-subscriber'];
    session010MethodSessionLivelinessGet = exports6['zenoh:runtime/session@0.1.0#[method]session.liveliness-get'];
    session010MethodSessionDeclarePublisher = exports6['zenoh:runtime/session@0.1.0#[method]session.declare-publisher'];
    session010MethodSessionDeclarePublisherWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]session.declare-publisher-with-options'];
    session010MethodSessionGet = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.get']);
    session010MethodSessionGetWithOptions = exports6['zenoh:runtime/session@0.1.0#[method]session.get-with-options'];
    session010MethodSessionClose = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.close']);
    session010MethodSessionCloseAsync = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.close-async']);
    session010MethodSessionPump = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#[method]session.pump']);
    session010MethodSessionUpdateConfig = exports6['zenoh:runtime/session@0.1.0#[method]session.update-config'];
    session010Open = WebAssembly.promising(exports6['zenoh:runtime/session@0.1.0#open']);
    session010Scout = exports6['zenoh:runtime/session@0.1.0#scout'];
    session010ZenohGitVersion = exports6['zenoh:runtime/session@0.1.0#zenoh-git-version'];
    session010ZenohFeatures = exports6['zenoh:runtime/session@0.1.0#zenoh-features'];
    session010KeyexprIsValid = exports6['zenoh:runtime/session@0.1.0#keyexpr-is-valid'];
    session010KeyexprCanonize = exports6['zenoh:runtime/session@0.1.0#keyexpr-canonize'];
    session010KeyexprIntersects = exports6['zenoh:runtime/session@0.1.0#keyexpr-intersects'];
    session010KeyexprIncludes = exports6['zenoh:runtime/session@0.1.0#keyexpr-includes'];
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
const session010 = {
  LivelinessToken: LivelinessToken,
  MatchingListener: MatchingListener,
  Publisher: Publisher,
  Querier: Querier,
  Query: Query,
  Queryable: Queryable,
  ReplyStream: ReplyStream,
  Session: Session,
  Subscription: Subscription,
  keyexprCanonize: keyexprCanonize,
  keyexprIncludes: keyexprIncludes,
  keyexprIntersects: keyexprIntersects,
  keyexprIsValid: keyexprIsValid,
  open: open,
  scout: scout,
  zenohFeatures: zenohFeatures,
  zenohGitVersion: zenohGitVersion,
  
};

export { session010 as session, session010 as 'zenoh:runtime/session@0.1.0',  }