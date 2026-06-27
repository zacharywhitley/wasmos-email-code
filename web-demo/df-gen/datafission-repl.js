export function instantiate(getCoreModule, imports, instantiateCore = WebAssembly.instantiate) {
  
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

const fetchCompile = url => fetch(url).then(WebAssembly.compileStreaming);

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


if (!getCoreModule) getCoreModule = (name) => fetchCompile(new URL(`./${name}`, import.meta.url));
const module0 = getCoreModule('datafission-repl.core.wasm');
const module1 = getCoreModule('datafission-repl.core2.wasm');
const module2 = getCoreModule('datafission-repl.core3.wasm');

const { cacheFunc, callCached, drop, dropCached, extensionCompare, extensionDisplay, extensionFunctionBlob, extensionFunctionBlobMulti, extensionFunctionI64, extensionFunctionI64Multi, extensionFunctionReturnType, extensionHash, extensionParse, instantiate, memoryGrow, memoryRead, memorySize, memoryWrite, reset } = imports['df:runtime/shim'];
const { dropBlob, loadBlob, residentBytes, setBudget, storeBlob } = imports['df:runtime/spill-store'];
const { Connection } = imports['sqlite:wasm/high-level'];
const { getEnvironment } = imports['wasi:cli/environment'];
const { exit } = imports['wasi:cli/exit'];
const { getStderr } = imports['wasi:cli/stderr'];
const { getStdin } = imports['wasi:cli/stdin'];
const { getStdout } = imports['wasi:cli/stdout'];
const { TerminalInput } = imports['wasi:cli/terminal-input'];
const { TerminalOutput } = imports['wasi:cli/terminal-output'];
const { getTerminalStderr } = imports['wasi:cli/terminal-stderr'];
const { getTerminalStdin } = imports['wasi:cli/terminal-stdin'];
const { getTerminalStdout } = imports['wasi:cli/terminal-stdout'];
const { now, subscribeDuration, subscribeInstant } = imports['wasi:clocks/monotonic-clock'];
const { now: now$1 } = imports['wasi:clocks/wall-clock'];
const { Error: Error$1 } = imports['wasi:io/error'];
const { Pollable } = imports['wasi:io/poll'];
const { InputStream, OutputStream } = imports['wasi:io/streams'];
const { insecureSeed } = imports['wasi:random/insecure-seed'];
const { getRandomU64 } = imports['wasi:random/random'];
let gen = (function* _initGenerator () {
  let exports0;
  const handleTable3 = [T_FLAG, 0];
  const captureTable3= new Map();
  let captureCnt3 = 0;
  handleTables[3] = handleTable3;
  
  function trampoline0() {
    _debugLog('[iface="wasi:cli/stdout@0.2.9", function="get-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stdout');
    const ret = getStdout();
    _debugLog('[iface="wasi:cli/stdout@0.2.9", function="get-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:cli/stdout@0.2.9", function="get-stdout"][Instruction::Return]', {
      funcName: 'get-stdout',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return handle0;
  }
  
  const handleTable4 = [T_FLAG, 0];
  const captureTable4= new Map();
  let captureCnt4 = 0;
  handleTables[4] = handleTable4;
  
  function trampoline1() {
    _debugLog('[iface="wasi:cli/stdin@0.2.9", function="get-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stdin');
    const ret = getStdin();
    _debugLog('[iface="wasi:cli/stdin@0.2.9", function="get-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    if (!(ret instanceof InputStream)) {
      throw new TypeError('Resource error: Not a valid "InputStream" resource.');
    }
    var handle0 = ret[symbolRscHandle];
    if (!handle0) {
      const rep = ret[symbolRscRep] || ++captureCnt4;
      captureTable4.set(rep, ret);
      handle0 = rscTableCreateOwn(handleTable4, rep);
    }
    _debugLog('[iface="wasi:cli/stdin@0.2.9", function="get-stdin"][Instruction::Return]', {
      funcName: 'get-stdin',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return handle0;
  }
  
  
  function trampoline5(arg0) {
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="set-budget"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'set-budget');
    setBudget(BigInt.asUintN(64, arg0));
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="set-budget"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="set-budget"][Instruction::Return]', {
      funcName: 'set-budget',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline6(arg0, arg1) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop-cached"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'drop-cached');
    dropCached(arg0 >>> 0, arg1 >>> 0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop-cached"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop-cached"][Instruction::Return]', {
      funcName: 'drop-cached',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline8() {
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="resident-bytes"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'resident-bytes');
    const ret = residentBytes();
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="resident-bytes"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="resident-bytes"][Instruction::Return]', {
      funcName: 'resident-bytes',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return toUint64(ret);
  }
  
  
  function trampoline9(arg0) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-size"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'memory-size');
    const ret = memorySize(arg0 >>> 0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-size"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-size"][Instruction::Return]', {
      funcName: 'memory-size',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return toUint32(ret);
  }
  
  
  function trampoline10(arg0) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'drop');
    drop(arg0 >>> 0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="drop"][Instruction::Return]', {
      funcName: 'drop',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline11(arg0) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="reset"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'reset');
    const ret = reset(arg0 >>> 0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="reset"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="reset"][Instruction::Return]', {
      funcName: 'reset',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return toUint32(ret);
  }
  
  
  function trampoline12() {
    _debugLog('[iface="wasi:random/random@0.2.9", function="get-random-u64"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-random-u64');
    const ret = getRandomU64();
    _debugLog('[iface="wasi:random/random@0.2.9", function="get-random-u64"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="wasi:random/random@0.2.9", function="get-random-u64"][Instruction::Return]', {
      funcName: 'get-random-u64',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return toUint64(ret);
  }
  
  
  function trampoline16(arg0) {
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
    _debugLog('[iface="wasi:cli/exit@0.2.9", function="exit"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'exit');
    exit(variant0);
    _debugLog('[iface="wasi:cli/exit@0.2.9", function="exit"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="wasi:cli/exit@0.2.9", function="exit"][Instruction::Return]', {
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
  
  function trampoline17(arg0) {
    var handle1 = arg0;
    var rep2 = handleTable1[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable1.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(Pollable.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    _debugLog('[iface="wasi:io/poll@0.2.9", function="[method]pollable.block"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]pollable.block');
    rsc0.block();
    _debugLog('[iface="wasi:io/poll@0.2.9", function="[method]pollable.block"] [Instruction::CallInterface] (sync, @ post-call)');
    for (const rsc of curResourceBorrows) {
      rsc[symbolRscHandle] = undefined;
    }
    curResourceBorrows = [];
    endCurrentTask(0);
    _debugLog('[iface="wasi:io/poll@0.2.9", function="[method]pollable.block"][Instruction::Return]', {
      funcName: '[method]pollable.block',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline18(arg0) {
    var handle1 = arg0;
    var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable3.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(OutputStream.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.subscribe');
    const ret = rsc0.subscribe();
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.subscribe"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.subscribe"][Instruction::Return]', {
      funcName: '[method]output-stream.subscribe',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return handle3;
  }
  
  
  function trampoline19() {
    _debugLog('[iface="wasi:cli/stderr@0.2.9", function="get-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-stderr');
    const ret = getStderr();
    _debugLog('[iface="wasi:cli/stderr@0.2.9", function="get-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:cli/stderr@0.2.9", function="get-stderr"][Instruction::Return]', {
      funcName: 'get-stderr',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return handle0;
  }
  
  
  function trampoline20() {
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="now"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'now');
    const ret = now();
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="now"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="now"][Instruction::Return]', {
      funcName: 'now',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return toUint64(ret);
  }
  
  
  function trampoline21(arg0) {
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-instant"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'subscribe-instant');
    const ret = subscribeInstant(BigInt.asUintN(64, arg0));
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-instant"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-instant"][Instruction::Return]', {
      funcName: 'subscribe-instant',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return handle0;
  }
  
  
  function trampoline22(arg0) {
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-duration"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'subscribe-duration');
    const ret = subscribeDuration(BigInt.asUintN(64, arg0));
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-duration"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:clocks/monotonic-clock@0.2.9", function="subscribe-duration"][Instruction::Return]', {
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
  const handleTable2 = [T_FLAG, 0];
  const captureTable2= new Map();
  let captureCnt2 = 0;
  handleTables[2] = handleTable2;
  
  function trampoline23(arg0, arg1, arg2) {
    var handle1 = arg0;
    var rep2 = handleTable4[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable4.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(InputStream.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]input-stream.blocking-read"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]input-stream.blocking-read');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.blockingRead(BigInt.asUintN(64, arg1))};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]input-stream.blocking-read"] [Instruction::CallInterface] (sync, @ post-call)');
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
              const rep = e[symbolRscRep] || ++captureCnt2;
              captureTable2.set(rep, e);
              handle4 = rscTableCreateOwn(handleTable2, rep);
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]input-stream.blocking-read"][Instruction::Return]', {
      funcName: '[method]input-stream.blocking-read',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline24(arg0, arg1) {
    var handle1 = arg0;
    var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable3.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(OutputStream.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.check-write"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.check-write');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.checkWrite()};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.check-write"] [Instruction::CallInterface] (sync, @ post-call)');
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
              const rep = e[symbolRscRep] || ++captureCnt2;
              captureTable2.set(rep, e);
              handle3 = rscTableCreateOwn(handleTable2, rep);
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.check-write"][Instruction::Return]', {
      funcName: '[method]output-stream.check-write',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline25(arg0, arg1) {
    var handle1 = arg0;
    var rep2 = handleTable3[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable3.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(OutputStream.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.blocking-flush');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.blockingFlush()};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-flush"] [Instruction::CallInterface] (sync, @ post-call)');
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
              const rep = e[symbolRscRep] || ++captureCnt2;
              captureTable2.set(rep, e);
              handle3 = rscTableCreateOwn(handleTable2, rep);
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-flush"][Instruction::Return]', {
      funcName: '[method]output-stream.blocking-flush',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline26(arg0, arg1, arg2, arg3) {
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.blocking-write-and-flush');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.blockingWriteAndFlush(result3)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-write-and-flush"] [Instruction::CallInterface] (sync, @ post-call)');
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
              const rep = e[symbolRscRep] || ++captureCnt2;
              captureTable2.set(rep, e);
              handle4 = rscTableCreateOwn(handleTable2, rep);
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.blocking-write-and-flush"][Instruction::Return]', {
      funcName: '[method]output-stream.blocking-write-and-flush',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline27(arg0, arg1, arg2, arg3) {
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.write"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]output-stream.write');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.write(result3)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.write"] [Instruction::CallInterface] (sync, @ post-call)');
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
              const rep = e[symbolRscRep] || ++captureCnt2;
              captureTable2.set(rep, e);
              handle4 = rscTableCreateOwn(handleTable2, rep);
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
    _debugLog('[iface="wasi:io/streams@0.2.9", function="[method]output-stream.write"][Instruction::Return]', {
      funcName: '[method]output-stream.write',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline28(arg0, arg1, arg2, arg3) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-hash"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-hash');
    const ret = extensionHash(arg0 >>> 0, result0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-hash"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant1 = ret;
    if (variant1 === null || variant1=== undefined) {
      dataView(memory0).setInt8(arg3 + 0, 0, true);
    } else {
      const e = variant1;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      dataView(memory0).setBigInt64(arg3 + 8, toUint64(e), true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-hash"][Instruction::Return]', {
      funcName: 'extension-hash',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline29(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    var ptr1 = arg3;
    var len1 = arg4;
    var result1 = new Uint8Array(memory0.buffer.slice(ptr1, ptr1 + len1 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-function-i64');
    const ret = extensionFunctionI64(arg0 >>> 0, result0, result1);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    if (variant2 === null || variant2=== undefined) {
      dataView(memory0).setInt8(arg5 + 0, 0, true);
    } else {
      const e = variant2;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      dataView(memory0).setBigInt64(arg5 + 8, toInt64(e), true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64"][Instruction::Return]', {
      funcName: 'extension-function-i64',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline30(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    var len2 = arg4;
    var base2 = arg3;
    var result2 = [];
    for (let i = 0; i < len2; i++) {
      const base = base2 + i * 8;
      var ptr1 = dataView(memory0).getUint32(base + 0, true);
      var len1 = dataView(memory0).getUint32(base + 4, true);
      var result1 = new Uint8Array(memory0.buffer.slice(ptr1, ptr1 + len1 * 1));
      result2.push(result1);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64-multi"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-function-i64-multi');
    const ret = extensionFunctionI64Multi(arg0 >>> 0, result0, result2);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64-multi"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant3 = ret;
    if (variant3 === null || variant3=== undefined) {
      dataView(memory0).setInt8(arg5 + 0, 0, true);
    } else {
      const e = variant3;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      dataView(memory0).setBigInt64(arg5 + 8, toInt64(e), true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-i64-multi"][Instruction::Return]', {
      funcName: 'extension-function-i64-multi',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline31(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    var ptr1 = arg3;
    var len1 = arg4;
    var result1 = new Uint8Array(memory0.buffer.slice(ptr1, ptr1 + len1 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-function-blob');
    const ret = extensionFunctionBlob(arg0 >>> 0, result0, result1);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant3 = ret;
    if (variant3 === null || variant3=== undefined) {
      dataView(memory0).setInt8(arg5 + 0, 0, true);
    } else {
      const e = variant3;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      var val2 = e;
      var len2 = val2.byteLength;
      var ptr2 = realloc0(0, 0, 1, len2 * 1);
      var src2 = new Uint8Array(val2.buffer || val2, val2.byteOffset, len2 * 1);
      (new Uint8Array(memory0.buffer, ptr2, len2 * 1)).set(src2);
      dataView(memory0).setUint32(arg5 + 8, len2, true);
      dataView(memory0).setUint32(arg5 + 4, ptr2, true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob"][Instruction::Return]', {
      funcName: 'extension-function-blob',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline32(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    var len2 = arg4;
    var base2 = arg3;
    var result2 = [];
    for (let i = 0; i < len2; i++) {
      const base = base2 + i * 8;
      var ptr1 = dataView(memory0).getUint32(base + 0, true);
      var len1 = dataView(memory0).getUint32(base + 4, true);
      var result1 = new Uint8Array(memory0.buffer.slice(ptr1, ptr1 + len1 * 1));
      result2.push(result1);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob-multi"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-function-blob-multi');
    const ret = extensionFunctionBlobMulti(arg0 >>> 0, result0, result2);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob-multi"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant4 = ret;
    if (variant4 === null || variant4=== undefined) {
      dataView(memory0).setInt8(arg5 + 0, 0, true);
    } else {
      const e = variant4;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      var val3 = e;
      var len3 = val3.byteLength;
      var ptr3 = realloc0(0, 0, 1, len3 * 1);
      var src3 = new Uint8Array(val3.buffer || val3, val3.byteOffset, len3 * 1);
      (new Uint8Array(memory0.buffer, ptr3, len3 * 1)).set(src3);
      dataView(memory0).setUint32(arg5 + 8, len3, true);
      dataView(memory0).setUint32(arg5 + 4, ptr3, true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-blob-multi"][Instruction::Return]', {
      funcName: 'extension-function-blob-multi',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline33(arg0, arg1, arg2, arg3) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-return-type"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-function-return-type');
    const ret = extensionFunctionReturnType(arg0 >>> 0, result0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-return-type"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    if (variant2 === null || variant2=== undefined) {
      dataView(memory0).setInt8(arg3 + 0, 0, true);
    } else {
      const e = variant2;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var ptr1 = utf8Encode(e, realloc0, memory0);
      var len1 = utf8EncodedLen;
      dataView(memory0).setUint32(arg3 + 8, len1, true);
      dataView(memory0).setUint32(arg3 + 4, ptr1, true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-function-return-type"][Instruction::Return]', {
      funcName: 'extension-function-return-type',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline34(arg0, arg1, arg2, arg3) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-parse"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-parse');
    const ret = extensionParse(arg0 >>> 0, result0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-parse"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    if (variant2 === null || variant2=== undefined) {
      dataView(memory0).setInt8(arg3 + 0, 0, true);
    } else {
      const e = variant2;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var val1 = e;
      var len1 = val1.byteLength;
      var ptr1 = realloc0(0, 0, 1, len1 * 1);
      var src1 = new Uint8Array(val1.buffer || val1, val1.byteOffset, len1 * 1);
      (new Uint8Array(memory0.buffer, ptr1, len1 * 1)).set(src1);
      dataView(memory0).setUint32(arg3 + 8, len1, true);
      dataView(memory0).setUint32(arg3 + 4, ptr1, true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-parse"][Instruction::Return]', {
      funcName: 'extension-parse',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline35(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    var ptr1 = arg3;
    var len1 = arg4;
    var result1 = new Uint8Array(memory0.buffer.slice(ptr1, ptr1 + len1 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-compare"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-compare');
    const ret = extensionCompare(arg0 >>> 0, result0, result1);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-compare"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    if (variant2 === null || variant2=== undefined) {
      dataView(memory0).setInt8(arg5 + 0, 0, true);
    } else {
      const e = variant2;
      dataView(memory0).setInt8(arg5 + 0, 1, true);
      dataView(memory0).setInt32(arg5 + 4, toInt32(e), true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-compare"][Instruction::Return]', {
      funcName: 'extension-compare',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline36(arg0, arg1, arg2, arg3) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-display"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'extension-display');
    const ret = extensionDisplay(arg0 >>> 0, result0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-display"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    if (variant2 === null || variant2=== undefined) {
      dataView(memory0).setInt8(arg3 + 0, 0, true);
    } else {
      const e = variant2;
      dataView(memory0).setInt8(arg3 + 0, 1, true);
      var ptr1 = utf8Encode(e, realloc0, memory0);
      var len1 = utf8EncodedLen;
      dataView(memory0).setUint32(arg3 + 8, len1, true);
      dataView(memory0).setUint32(arg3 + 4, ptr1, true);
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="extension-display"][Instruction::Return]', {
      funcName: 'extension-display',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline37(arg0, arg1, arg2) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-grow"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'memory-grow');
    let ret;
    try {
      ret = { tag: 'ok', val: memoryGrow(arg0 >>> 0, arg1 >>> 0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-grow"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant1 = ret;
    switch (variant1.tag) {
      case 'ok': {
        const e = variant1.val;
        dataView(memory0).setInt8(arg2 + 0, 0, true);
        dataView(memory0).setInt32(arg2 + 4, toUint32(e), true);
        break;
      }
      case 'err': {
        const e = variant1.val;
        dataView(memory0).setInt8(arg2 + 0, 1, true);
        var ptr0 = utf8Encode(e, realloc0, memory0);
        var len0 = utf8EncodedLen;
        dataView(memory0).setUint32(arg2 + 8, len0, true);
        dataView(memory0).setUint32(arg2 + 4, ptr0, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-grow"][Instruction::Return]', {
      funcName: 'memory-grow',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline38(arg0, arg1, arg2, arg3) {
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-read"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'memory-read');
    const ret = memoryRead(arg0 >>> 0, arg1 >>> 0, arg2 >>> 0);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-read"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var val0 = ret;
    var len0 = val0.byteLength;
    var ptr0 = realloc0(0, 0, 1, len0 * 1);
    var src0 = new Uint8Array(val0.buffer || val0, val0.byteOffset, len0 * 1);
    (new Uint8Array(memory0.buffer, ptr0, len0 * 1)).set(src0);
    dataView(memory0).setUint32(arg3 + 4, len0, true);
    dataView(memory0).setUint32(arg3 + 0, ptr0, true);
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-read"][Instruction::Return]', {
      funcName: 'memory-read',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline39(arg0, arg1, arg2, arg3, arg4) {
    var ptr0 = arg1;
    var len0 = arg2;
    var result0 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr0, len0));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="cache-func"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'cache-func');
    let ret;
    try {
      ret = { tag: 'ok', val: cacheFunc(arg0 >>> 0, result0, arg3 >>> 0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="cache-func"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg4 + 0, 0, true);
        dataView(memory0).setInt32(arg4 + 4, toUint32(e), true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg4 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg4 + 8, len1, true);
        dataView(memory0).setUint32(arg4 + 4, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="cache-func"][Instruction::Return]', {
      funcName: 'cache-func',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline40(arg0, arg1, arg2, arg3, arg4) {
    var ptr0 = arg2;
    var len0 = arg3;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-write"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'memory-write');
    let ret;
    try {
      ret = { tag: 'ok', val: memoryWrite(arg0 >>> 0, arg1 >>> 0, result0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-write"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg4 + 0, 0, true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg4 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg4 + 8, len1, true);
        dataView(memory0).setUint32(arg4 + 4, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="memory-write"][Instruction::Return]', {
      funcName: 'memory-write',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline41(arg0, arg1, arg2, arg3, arg4, arg5) {
    var ptr0 = arg3;
    var len0 = arg4;
    var result0 = new BigInt64Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 8));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="call-cached"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'call-cached');
    let ret;
    try {
      ret = { tag: 'ok', val: callCached(arg0 >>> 0, arg1 >>> 0, arg2 >>> 0, result0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="call-cached"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg5 + 0, 0, true);
        dataView(memory0).setBigInt64(arg5 + 8, toInt64(e), true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg5 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg5 + 12, len1, true);
        dataView(memory0).setUint32(arg5 + 8, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="call-cached"][Instruction::Return]', {
      funcName: 'call-cached',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline42(arg0, arg1, arg2) {
    var ptr0 = arg0;
    var len0 = arg1;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    _debugLog('[iface="df:runtime/shim@0.1.0", function="instantiate"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'instantiate');
    let ret;
    try {
      ret = { tag: 'ok', val: instantiate(result0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="instantiate"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg2 + 0, 0, true);
        dataView(memory0).setInt32(arg2 + 4, toUint32(e), true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg2 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg2 + 8, len1, true);
        dataView(memory0).setUint32(arg2 + 4, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/shim@0.1.0", function="instantiate"][Instruction::Return]', {
      funcName: 'instantiate',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline43(arg0, arg1, arg2) {
    var ptr0 = arg0;
    var len0 = arg1;
    var result0 = new Uint8Array(memory0.buffer.slice(ptr0, ptr0 + len0 * 1));
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="store-blob"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'store-blob');
    let ret;
    try {
      ret = { tag: 'ok', val: storeBlob(result0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="store-blob"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg2 + 0, 0, true);
        dataView(memory0).setInt32(arg2 + 4, toUint32(e), true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg2 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg2 + 8, len1, true);
        dataView(memory0).setUint32(arg2 + 4, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="store-blob"][Instruction::Return]', {
      funcName: 'store-blob',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline44(arg0, arg1) {
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="load-blob"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'load-blob');
    let ret;
    try {
      ret = { tag: 'ok', val: loadBlob(arg0 >>> 0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="load-blob"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant2 = ret;
    switch (variant2.tag) {
      case 'ok': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg1 + 0, 0, true);
        var val0 = e;
        var len0 = val0.byteLength;
        var ptr0 = realloc0(0, 0, 1, len0 * 1);
        var src0 = new Uint8Array(val0.buffer || val0, val0.byteOffset, len0 * 1);
        (new Uint8Array(memory0.buffer, ptr0, len0 * 1)).set(src0);
        dataView(memory0).setUint32(arg1 + 8, len0, true);
        dataView(memory0).setUint32(arg1 + 4, ptr0, true);
        break;
      }
      case 'err': {
        const e = variant2.val;
        dataView(memory0).setInt8(arg1 + 0, 1, true);
        var ptr1 = utf8Encode(e, realloc0, memory0);
        var len1 = utf8EncodedLen;
        dataView(memory0).setUint32(arg1 + 8, len1, true);
        dataView(memory0).setUint32(arg1 + 4, ptr1, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="load-blob"][Instruction::Return]', {
      funcName: 'load-blob',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline45(arg0, arg1) {
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="drop-blob"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'drop-blob');
    let ret;
    try {
      ret = { tag: 'ok', val: dropBlob(arg0 >>> 0)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="drop-blob"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var variant1 = ret;
    switch (variant1.tag) {
      case 'ok': {
        const e = variant1.val;
        dataView(memory0).setInt8(arg1 + 0, 0, true);
        break;
      }
      case 'err': {
        const e = variant1.val;
        dataView(memory0).setInt8(arg1 + 0, 1, true);
        var ptr0 = utf8Encode(e, realloc0, memory0);
        var len0 = utf8EncodedLen;
        dataView(memory0).setUint32(arg1 + 8, len0, true);
        dataView(memory0).setUint32(arg1 + 4, ptr0, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="df:runtime/spill-store@0.1.0", function="drop-blob"][Instruction::Return]', {
      funcName: 'drop-blob',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  const handleTable0 = [T_FLAG, 0];
  const captureTable0= new Map();
  let captureCnt0 = 0;
  handleTables[0] = handleTable0;
  
  function trampoline46(arg0, arg1, arg2, arg3, arg4, arg5) {
    var handle1 = arg0;
    var rep2 = handleTable0[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable0.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(Connection.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    var ptr3 = arg1;
    var len3 = arg2;
    var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
    var len7 = arg4;
    var base7 = arg3;
    var result7 = [];
    for (let i = 0; i < len7; i++) {
      const base = base7 + i * 16;
      let variant6;
      switch (dataView(memory0).getUint8(base + 0, true)) {
        case 0: {
          variant6= {
            tag: 'null',
          };
          break;
        }
        case 1: {
          variant6= {
            tag: 'integer',
            val: dataView(memory0).getBigInt64(base + 8, true)
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'real',
            val: dataView(memory0).getFloat64(base + 8, true)
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory0).getUint32(base + 8, true);
          var len4 = dataView(memory0).getUint32(base + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
          variant6= {
            tag: 'text',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory0).getUint32(base + 8, true);
          var len5 = dataView(memory0).getUint32(base + 12, true);
          var result5 = new Uint8Array(memory0.buffer.slice(ptr5, ptr5 + len5 * 1));
          variant6= {
            tag: 'blob',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for Value');
        }
      }
      result7.push(variant6);
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.execute-with-params"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]connection.execute-with-params');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.executeWithParams(result3, result7)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.execute-with-params"] [Instruction::CallInterface] (sync, @ post-call)');
    for (const rsc of curResourceBorrows) {
      rsc[symbolRscHandle] = undefined;
    }
    curResourceBorrows = [];
    endCurrentTask(0);
    var variant11 = ret;
    switch (variant11.tag) {
      case 'ok': {
        const e = variant11.val;
        dataView(memory0).setInt8(arg5 + 0, 0, true);
        var {changes: v8_0, lastInsertRowid: v8_1 } = e;
        dataView(memory0).setInt32(arg5 + 8, toInt32(v8_0), true);
        dataView(memory0).setBigInt64(arg5 + 16, toInt64(v8_1), true);
        break;
      }
      case 'err': {
        const e = variant11.val;
        dataView(memory0).setInt8(arg5 + 0, 1, true);
        var {code: v9_0, extendedCode: v9_1, message: v9_2 } = e;
        dataView(memory0).setInt32(arg5 + 8, toInt32(v9_0), true);
        dataView(memory0).setInt32(arg5 + 12, toInt32(v9_1), true);
        var ptr10 = utf8Encode(v9_2, realloc0, memory0);
        var len10 = utf8EncodedLen;
        dataView(memory0).setUint32(arg5 + 20, len10, true);
        dataView(memory0).setUint32(arg5 + 16, ptr10, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.execute-with-params"][Instruction::Return]', {
      funcName: '[method]connection.execute-with-params',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline47(arg0, arg1, arg2, arg3, arg4, arg5) {
    var handle1 = arg0;
    var rep2 = handleTable0[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable0.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(Connection.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    var ptr3 = arg1;
    var len3 = arg2;
    var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
    var len7 = arg4;
    var base7 = arg3;
    var result7 = [];
    for (let i = 0; i < len7; i++) {
      const base = base7 + i * 16;
      let variant6;
      switch (dataView(memory0).getUint8(base + 0, true)) {
        case 0: {
          variant6= {
            tag: 'null',
          };
          break;
        }
        case 1: {
          variant6= {
            tag: 'integer',
            val: dataView(memory0).getBigInt64(base + 8, true)
          };
          break;
        }
        case 2: {
          variant6= {
            tag: 'real',
            val: dataView(memory0).getFloat64(base + 8, true)
          };
          break;
        }
        case 3: {
          var ptr4 = dataView(memory0).getUint32(base + 8, true);
          var len4 = dataView(memory0).getUint32(base + 12, true);
          var result4 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr4, len4));
          variant6= {
            tag: 'text',
            val: result4
          };
          break;
        }
        case 4: {
          var ptr5 = dataView(memory0).getUint32(base + 8, true);
          var len5 = dataView(memory0).getUint32(base + 12, true);
          var result5 = new Uint8Array(memory0.buffer.slice(ptr5, ptr5 + len5 * 1));
          variant6= {
            tag: 'blob',
            val: result5
          };
          break;
        }
        default: {
          throw new TypeError('invalid variant discriminant for Value');
        }
      }
      result7.push(variant6);
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query-with-params"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]connection.query-with-params');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.queryWithParams(result3, result7)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query-with-params"] [Instruction::CallInterface] (sync, @ post-call)');
    for (const rsc of curResourceBorrows) {
      rsc[symbolRscHandle] = undefined;
    }
    curResourceBorrows = [];
    endCurrentTask(0);
    var variant19 = ret;
    switch (variant19.tag) {
      case 'ok': {
        const e = variant19.val;
        dataView(memory0).setInt8(arg5 + 0, 0, true);
        var {columnNames: v8_0, rows: v8_1 } = e;
        var vec10 = v8_0;
        var len10 = vec10.length;
        var result10 = realloc0(0, 0, 4, len10 * 8);
        for (let i = 0; i < vec10.length; i++) {
          const e = vec10[i];
          const base = result10 + i * 8;var ptr9 = utf8Encode(e, realloc0, memory0);
          var len9 = utf8EncodedLen;
          dataView(memory0).setUint32(base + 4, len9, true);
          dataView(memory0).setUint32(base + 0, ptr9, true);
        }
        dataView(memory0).setUint32(arg5 + 8, len10, true);
        dataView(memory0).setUint32(arg5 + 4, result10, true);
        var vec16 = v8_1;
        var len16 = vec16.length;
        var result16 = realloc0(0, 0, 4, len16 * 8);
        for (let i = 0; i < vec16.length; i++) {
          const e = vec16[i];
          const base = result16 + i * 8;var {columns: v11_0 } = e;
          var vec15 = v11_0;
          var len15 = vec15.length;
          var result15 = realloc0(0, 0, 8, len15 * 16);
          for (let i = 0; i < vec15.length; i++) {
            const e = vec15[i];
            const base = result15 + i * 16;var variant14 = e;
            switch (variant14.tag) {
              case 'null': {
                dataView(memory0).setInt8(base + 0, 0, true);
                break;
              }
              case 'integer': {
                const e = variant14.val;
                dataView(memory0).setInt8(base + 0, 1, true);
                dataView(memory0).setBigInt64(base + 8, toInt64(e), true);
                break;
              }
              case 'real': {
                const e = variant14.val;
                dataView(memory0).setInt8(base + 0, 2, true);
                dataView(memory0).setFloat64(base + 8, +e, true);
                break;
              }
              case 'text': {
                const e = variant14.val;
                dataView(memory0).setInt8(base + 0, 3, true);
                var ptr12 = utf8Encode(e, realloc0, memory0);
                var len12 = utf8EncodedLen;
                dataView(memory0).setUint32(base + 12, len12, true);
                dataView(memory0).setUint32(base + 8, ptr12, true);
                break;
              }
              case 'blob': {
                const e = variant14.val;
                dataView(memory0).setInt8(base + 0, 4, true);
                var val13 = e;
                var len13 = val13.byteLength;
                var ptr13 = realloc0(0, 0, 1, len13 * 1);
                var src13 = new Uint8Array(val13.buffer || val13, val13.byteOffset, len13 * 1);
                (new Uint8Array(memory0.buffer, ptr13, len13 * 1)).set(src13);
                dataView(memory0).setUint32(base + 12, len13, true);
                dataView(memory0).setUint32(base + 8, ptr13, true);
                break;
              }
              default: {
                throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant14.tag)}\` (received \`${variant14}\`) specified for \`Value\``);
              }
            }
          }
          dataView(memory0).setUint32(base + 4, len15, true);
          dataView(memory0).setUint32(base + 0, result15, true);
        }
        dataView(memory0).setUint32(arg5 + 16, len16, true);
        dataView(memory0).setUint32(arg5 + 12, result16, true);
        break;
      }
      case 'err': {
        const e = variant19.val;
        dataView(memory0).setInt8(arg5 + 0, 1, true);
        var {code: v17_0, extendedCode: v17_1, message: v17_2 } = e;
        dataView(memory0).setInt32(arg5 + 4, toInt32(v17_0), true);
        dataView(memory0).setInt32(arg5 + 8, toInt32(v17_1), true);
        var ptr18 = utf8Encode(v17_2, realloc0, memory0);
        var len18 = utf8EncodedLen;
        dataView(memory0).setUint32(arg5 + 16, len18, true);
        dataView(memory0).setUint32(arg5 + 12, ptr18, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query-with-params"][Instruction::Return]', {
      funcName: '[method]connection.query-with-params',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline48(arg0, arg1, arg2, arg3) {
    var handle1 = arg0;
    var rep2 = handleTable0[(handle1 << 1) + 1] & ~T_FLAG;
    var rsc0 = captureTable0.get(rep2);
    if (!rsc0) {
      rsc0 = Object.create(Connection.prototype);
      Object.defineProperty(rsc0, symbolRscHandle, { writable: true, value: handle1});
      Object.defineProperty(rsc0, symbolRscRep, { writable: true, value: rep2});
    }
    curResourceBorrows.push(rsc0);
    var ptr3 = arg1;
    var len3 = arg2;
    var result3 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr3, len3));
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, '[method]connection.query');
    let ret;
    try {
      ret = { tag: 'ok', val: rsc0.query(result3)};
    } catch (e) {
      ret = { tag: 'err', val: getErrorPayload(e) };
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query"] [Instruction::CallInterface] (sync, @ post-call)');
    for (const rsc of curResourceBorrows) {
      rsc[symbolRscHandle] = undefined;
    }
    curResourceBorrows = [];
    endCurrentTask(0);
    var variant15 = ret;
    switch (variant15.tag) {
      case 'ok': {
        const e = variant15.val;
        dataView(memory0).setInt8(arg3 + 0, 0, true);
        var {columnNames: v4_0, rows: v4_1 } = e;
        var vec6 = v4_0;
        var len6 = vec6.length;
        var result6 = realloc0(0, 0, 4, len6 * 8);
        for (let i = 0; i < vec6.length; i++) {
          const e = vec6[i];
          const base = result6 + i * 8;var ptr5 = utf8Encode(e, realloc0, memory0);
          var len5 = utf8EncodedLen;
          dataView(memory0).setUint32(base + 4, len5, true);
          dataView(memory0).setUint32(base + 0, ptr5, true);
        }
        dataView(memory0).setUint32(arg3 + 8, len6, true);
        dataView(memory0).setUint32(arg3 + 4, result6, true);
        var vec12 = v4_1;
        var len12 = vec12.length;
        var result12 = realloc0(0, 0, 4, len12 * 8);
        for (let i = 0; i < vec12.length; i++) {
          const e = vec12[i];
          const base = result12 + i * 8;var {columns: v7_0 } = e;
          var vec11 = v7_0;
          var len11 = vec11.length;
          var result11 = realloc0(0, 0, 8, len11 * 16);
          for (let i = 0; i < vec11.length; i++) {
            const e = vec11[i];
            const base = result11 + i * 16;var variant10 = e;
            switch (variant10.tag) {
              case 'null': {
                dataView(memory0).setInt8(base + 0, 0, true);
                break;
              }
              case 'integer': {
                const e = variant10.val;
                dataView(memory0).setInt8(base + 0, 1, true);
                dataView(memory0).setBigInt64(base + 8, toInt64(e), true);
                break;
              }
              case 'real': {
                const e = variant10.val;
                dataView(memory0).setInt8(base + 0, 2, true);
                dataView(memory0).setFloat64(base + 8, +e, true);
                break;
              }
              case 'text': {
                const e = variant10.val;
                dataView(memory0).setInt8(base + 0, 3, true);
                var ptr8 = utf8Encode(e, realloc0, memory0);
                var len8 = utf8EncodedLen;
                dataView(memory0).setUint32(base + 12, len8, true);
                dataView(memory0).setUint32(base + 8, ptr8, true);
                break;
              }
              case 'blob': {
                const e = variant10.val;
                dataView(memory0).setInt8(base + 0, 4, true);
                var val9 = e;
                var len9 = val9.byteLength;
                var ptr9 = realloc0(0, 0, 1, len9 * 1);
                var src9 = new Uint8Array(val9.buffer || val9, val9.byteOffset, len9 * 1);
                (new Uint8Array(memory0.buffer, ptr9, len9 * 1)).set(src9);
                dataView(memory0).setUint32(base + 12, len9, true);
                dataView(memory0).setUint32(base + 8, ptr9, true);
                break;
              }
              default: {
                throw new TypeError(`invalid variant tag value \`${JSON.stringify(variant10.tag)}\` (received \`${variant10}\`) specified for \`Value\``);
              }
            }
          }
          dataView(memory0).setUint32(base + 4, len11, true);
          dataView(memory0).setUint32(base + 0, result11, true);
        }
        dataView(memory0).setUint32(arg3 + 16, len12, true);
        dataView(memory0).setUint32(arg3 + 12, result12, true);
        break;
      }
      case 'err': {
        const e = variant15.val;
        dataView(memory0).setInt8(arg3 + 0, 1, true);
        var {code: v13_0, extendedCode: v13_1, message: v13_2 } = e;
        dataView(memory0).setInt32(arg3 + 4, toInt32(v13_0), true);
        dataView(memory0).setInt32(arg3 + 8, toInt32(v13_1), true);
        var ptr14 = utf8Encode(v13_2, realloc0, memory0);
        var len14 = utf8EncodedLen;
        dataView(memory0).setUint32(arg3 + 16, len14, true);
        dataView(memory0).setUint32(arg3 + 12, ptr14, true);
        break;
      }
      default: {
        throw new TypeError('invalid variant specified for result');
      }
    }
    _debugLog('[iface="sqlite:wasm/high-level@0.1.0", function="[method]connection.query"][Instruction::Return]', {
      funcName: '[method]connection.query',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline49(arg0) {
    _debugLog('[iface="wasi:random/insecure-seed@0.2.9", function="insecure-seed"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'insecure-seed');
    const ret = insecureSeed();
    _debugLog('[iface="wasi:random/insecure-seed@0.2.9", function="insecure-seed"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var [tuple0_0, tuple0_1] = ret;
    dataView(memory0).setBigInt64(arg0 + 0, toUint64(tuple0_0), true);
    dataView(memory0).setBigInt64(arg0 + 8, toUint64(tuple0_1), true);
    _debugLog('[iface="wasi:random/insecure-seed@0.2.9", function="insecure-seed"][Instruction::Return]', {
      funcName: 'insecure-seed',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline50(arg0) {
    _debugLog('[iface="wasi:cli/environment@0.2.9", function="get-environment"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-environment');
    const ret = getEnvironment();
    _debugLog('[iface="wasi:cli/environment@0.2.9", function="get-environment"] [Instruction::CallInterface] (sync, @ post-call)');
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
    _debugLog('[iface="wasi:cli/environment@0.2.9", function="get-environment"][Instruction::Return]', {
      funcName: 'get-environment',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  const handleTable5 = [T_FLAG, 0];
  const captureTable5= new Map();
  let captureCnt5 = 0;
  handleTables[5] = handleTable5;
  
  function trampoline51(arg0) {
    _debugLog('[iface="wasi:cli/terminal-stdin@0.2.9", function="get-terminal-stdin"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stdin');
    const ret = getTerminalStdin();
    _debugLog('[iface="wasi:cli/terminal-stdin@0.2.9", function="get-terminal-stdin"] [Instruction::CallInterface] (sync, @ post-call)');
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
        const rep = e[symbolRscRep] || ++captureCnt5;
        captureTable5.set(rep, e);
        handle0 = rscTableCreateOwn(handleTable5, rep);
      }
      dataView(memory0).setInt32(arg0 + 4, handle0, true);
    }
    _debugLog('[iface="wasi:cli/terminal-stdin@0.2.9", function="get-terminal-stdin"][Instruction::Return]', {
      funcName: 'get-terminal-stdin',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  const handleTable6 = [T_FLAG, 0];
  const captureTable6= new Map();
  let captureCnt6 = 0;
  handleTables[6] = handleTable6;
  
  function trampoline52(arg0) {
    _debugLog('[iface="wasi:cli/terminal-stdout@0.2.9", function="get-terminal-stdout"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stdout');
    const ret = getTerminalStdout();
    _debugLog('[iface="wasi:cli/terminal-stdout@0.2.9", function="get-terminal-stdout"] [Instruction::CallInterface] (sync, @ post-call)');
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
        const rep = e[symbolRscRep] || ++captureCnt6;
        captureTable6.set(rep, e);
        handle0 = rscTableCreateOwn(handleTable6, rep);
      }
      dataView(memory0).setInt32(arg0 + 4, handle0, true);
    }
    _debugLog('[iface="wasi:cli/terminal-stdout@0.2.9", function="get-terminal-stdout"][Instruction::Return]', {
      funcName: 'get-terminal-stdout',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline53(arg0) {
    _debugLog('[iface="wasi:cli/terminal-stderr@0.2.9", function="get-terminal-stderr"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'get-terminal-stderr');
    const ret = getTerminalStderr();
    _debugLog('[iface="wasi:cli/terminal-stderr@0.2.9", function="get-terminal-stderr"] [Instruction::CallInterface] (sync, @ post-call)');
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
        const rep = e[symbolRscRep] || ++captureCnt6;
        captureTable6.set(rep, e);
        handle0 = rscTableCreateOwn(handleTable6, rep);
      }
      dataView(memory0).setInt32(arg0 + 4, handle0, true);
    }
    _debugLog('[iface="wasi:cli/terminal-stderr@0.2.9", function="get-terminal-stderr"][Instruction::Return]', {
      funcName: 'get-terminal-stderr',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  
  function trampoline54(arg0) {
    _debugLog('[iface="wasi:clocks/wall-clock@0.2.9", function="now"] [Instruction::CallInterface] (async? sync, @ enter)');
    const _interface_call_currentTaskID = startCurrentTask(0, false, 'now');
    const ret = now$1();
    _debugLog('[iface="wasi:clocks/wall-clock@0.2.9", function="now"] [Instruction::CallInterface] (sync, @ post-call)');
    endCurrentTask(0);
    var {seconds: v0_0, nanoseconds: v0_1 } = ret;
    dataView(memory0).setBigInt64(arg0 + 0, toUint64(v0_0), true);
    dataView(memory0).setInt32(arg0 + 8, toUint32(v0_1), true);
    _debugLog('[iface="wasi:clocks/wall-clock@0.2.9", function="now"][Instruction::Return]', {
      funcName: 'now',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  
  let exports2;
  let postReturn0;
  function trampoline2(handle) {
    const handleEntry = rscTableRemove(handleTable4, handle);
    if (handleEntry.own) {
      
      const rsc = captureTable4.get(handleEntry.rep);
      if (rsc) {
        if (rsc[symbolDispose]) rsc[symbolDispose]();
        captureTable4.delete(handleEntry.rep);
      } else if (InputStream[symbolCabiDispose]) {
        InputStream[symbolCabiDispose](handleEntry.rep);
      }
    }
  }
  function trampoline3(handle) {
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
  function trampoline4(handle) {
    const handleEntry = rscTableRemove(handleTable2, handle);
    if (handleEntry.own) {
      
      const rsc = captureTable2.get(handleEntry.rep);
      if (rsc) {
        if (rsc[symbolDispose]) rsc[symbolDispose]();
        captureTable2.delete(handleEntry.rep);
      } else if (Error$1[symbolCabiDispose]) {
        Error$1[symbolCabiDispose](handleEntry.rep);
      }
    }
  }
  function trampoline7(handle) {
    const handleEntry = rscTableRemove(handleTable0, handle);
    if (handleEntry.own) {
      
      const rsc = captureTable0.get(handleEntry.rep);
      if (rsc) {
        if (rsc[symbolDispose]) rsc[symbolDispose]();
        captureTable0.delete(handleEntry.rep);
      } else if (Connection[symbolCabiDispose]) {
        Connection[symbolCabiDispose](handleEntry.rep);
      }
    }
  }
  function trampoline13(handle) {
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
  function trampoline14(handle) {
    const handleEntry = rscTableRemove(handleTable5, handle);
    if (handleEntry.own) {
      
      const rsc = captureTable5.get(handleEntry.rep);
      if (rsc) {
        if (rsc[symbolDispose]) rsc[symbolDispose]();
        captureTable5.delete(handleEntry.rep);
      } else if (TerminalInput[symbolCabiDispose]) {
        TerminalInput[symbolCabiDispose](handleEntry.rep);
      }
    }
  }
  function trampoline15(handle) {
    const handleEntry = rscTableRemove(handleTable6, handle);
    if (handleEntry.own) {
      
      const rsc = captureTable6.get(handleEntry.rep);
      if (rsc) {
        if (rsc[symbolDispose]) rsc[symbolDispose]();
        captureTable6.delete(handleEntry.rep);
      } else if (TerminalOutput[symbolCabiDispose]) {
        TerminalOutput[symbolCabiDispose](handleEntry.rep);
      }
    }
  }
  Promise.all([module0, module1, module2]).catch(() => {});
  ({ exports: exports0 } = yield instantiateCore(yield module1));
  ({ exports: exports1 } = yield instantiateCore(yield module0, {
    'df:runtime/shim@0.1.0': {
      'cache-func': exports0['16'],
      'call-cached': exports0['18'],
      drop: trampoline10,
      'drop-cached': trampoline6,
      'extension-compare': exports0['12'],
      'extension-display': exports0['13'],
      'extension-function-blob': exports0['8'],
      'extension-function-blob-multi': exports0['9'],
      'extension-function-i64': exports0['6'],
      'extension-function-i64-multi': exports0['7'],
      'extension-function-return-type': exports0['10'],
      'extension-hash': exports0['5'],
      'extension-parse': exports0['11'],
      instantiate: exports0['19'],
      'memory-grow': exports0['14'],
      'memory-read': exports0['15'],
      'memory-size': trampoline9,
      'memory-write': exports0['17'],
      reset: trampoline11,
    },
    'df:runtime/spill-store@0.1.0': {
      'drop-blob': exports0['22'],
      'load-blob': exports0['21'],
      'resident-bytes': trampoline8,
      'set-budget': trampoline5,
      'store-blob': exports0['20'],
    },
    'sqlite:wasm/high-level@0.1.0': {
      '[method]connection.execute-with-params': exports0['23'],
      '[method]connection.query': exports0['25'],
      '[method]connection.query-with-params': exports0['24'],
      '[resource-drop]connection': trampoline7,
    },
    'wasi:cli/environment@0.2.0': {
      'get-environment': exports0['27'],
    },
    'wasi:cli/exit@0.2.0': {
      exit: trampoline16,
    },
    'wasi:cli/stderr@0.2.0': {
      'get-stderr': trampoline19,
    },
    'wasi:cli/stdin@0.2.0': {
      'get-stdin': trampoline1,
    },
    'wasi:cli/stdout@0.2.0': {
      'get-stdout': trampoline0,
    },
    'wasi:cli/terminal-input@0.2.0': {
      '[resource-drop]terminal-input': trampoline14,
    },
    'wasi:cli/terminal-output@0.2.0': {
      '[resource-drop]terminal-output': trampoline15,
    },
    'wasi:cli/terminal-stderr@0.2.0': {
      'get-terminal-stderr': exports0['30'],
    },
    'wasi:cli/terminal-stdin@0.2.0': {
      'get-terminal-stdin': exports0['28'],
    },
    'wasi:cli/terminal-stdout@0.2.0': {
      'get-terminal-stdout': exports0['29'],
    },
    'wasi:clocks/monotonic-clock@0.2.0': {
      now: trampoline20,
      'subscribe-duration': trampoline22,
      'subscribe-instant': trampoline21,
    },
    'wasi:clocks/wall-clock@0.2.0': {
      now: exports0['31'],
    },
    'wasi:io/error@0.2.0': {
      '[resource-drop]error': trampoline4,
    },
    'wasi:io/poll@0.2.0': {
      '[method]pollable.block': trampoline17,
      '[resource-drop]pollable': trampoline13,
    },
    'wasi:io/streams@0.2.0': {
      '[method]input-stream.blocking-read': exports0['0'],
      '[method]output-stream.blocking-flush': exports0['2'],
      '[method]output-stream.blocking-write-and-flush': exports0['3'],
      '[method]output-stream.check-write': exports0['1'],
      '[method]output-stream.subscribe': trampoline18,
      '[method]output-stream.write': exports0['4'],
      '[resource-drop]input-stream': trampoline2,
      '[resource-drop]output-stream': trampoline3,
    },
    'wasi:random/insecure-seed@0.2.4': {
      'insecure-seed': exports0['26'],
    },
    'wasi:random/random@0.2.9': {
      'get-random-u64': trampoline12,
    },
  }));
  memory0 = exports1.memory;
  realloc0 = exports1.cabi_realloc;
  ({ exports: exports2 } = yield instantiateCore(yield module2, {
    '': {
      $imports: exports0.$imports,
      '0': trampoline23,
      '1': trampoline24,
      '10': trampoline33,
      '11': trampoline34,
      '12': trampoline35,
      '13': trampoline36,
      '14': trampoline37,
      '15': trampoline38,
      '16': trampoline39,
      '17': trampoline40,
      '18': trampoline41,
      '19': trampoline42,
      '2': trampoline25,
      '20': trampoline43,
      '21': trampoline44,
      '22': trampoline45,
      '23': trampoline46,
      '24': trampoline47,
      '25': trampoline48,
      '26': trampoline49,
      '27': trampoline50,
      '28': trampoline51,
      '29': trampoline52,
      '3': trampoline26,
      '30': trampoline53,
      '31': trampoline54,
      '4': trampoline27,
      '5': trampoline28,
      '6': trampoline29,
      '7': trampoline30,
      '8': trampoline31,
      '9': trampoline32,
    },
  }));
  postReturn0 = exports1['cabi_post_df:browser/api@0.1.0#execute'];
  let run020Run;
  
  function run() {
    _debugLog('[iface="wasi:cli/run@0.2.0", function="run"][Instruction::CallWasm] enter', {
      funcName: 'run',
      paramCount: 0,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'run020Run');
    const ret = run020Run();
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
    _debugLog('[iface="wasi:cli/run@0.2.0", function="run"][Instruction::Return]', {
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
  let api010Init;
  
  function init() {
    _debugLog('[iface="df:browser/api@0.1.0", function="init"][Instruction::CallWasm] enter', {
      funcName: 'init',
      paramCount: 0,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010Init');
    const ret = api010Init();
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="init"][Instruction::Return]', {
      funcName: 'init',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return ret;
  }
  let api010SessionNew;
  
  function sessionNew() {
    _debugLog('[iface="df:browser/api@0.1.0", function="session-new"][Instruction::CallWasm] enter', {
      funcName: 'session-new',
      paramCount: 0,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010SessionNew');
    const ret = api010SessionNew();
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="session-new"][Instruction::Return]', {
      funcName: 'session-new',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return ret >>> 0;
  }
  let api010SessionNewWithSpill;
  
  function sessionNewWithSpill(arg0) {
    _debugLog('[iface="df:browser/api@0.1.0", function="session-new-with-spill"][Instruction::CallWasm] enter', {
      funcName: 'session-new-with-spill',
      paramCount: 1,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010SessionNewWithSpill');
    const ret = api010SessionNewWithSpill(toUint64(arg0));
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="session-new-with-spill"][Instruction::Return]', {
      funcName: 'session-new-with-spill',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return ret >>> 0;
  }
  let api010SessionDrop;
  
  function sessionDrop(arg0) {
    _debugLog('[iface="df:browser/api@0.1.0", function="session-drop"][Instruction::CallWasm] enter', {
      funcName: 'session-drop',
      paramCount: 1,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010SessionDrop');
    api010SessionDrop(toUint32(arg0));
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="session-drop"][Instruction::Return]', {
      funcName: 'session-drop',
      paramCount: 0,
      async: false,
      postReturn: false
    });
  }
  let api010Execute;
  
  function execute(arg0, arg1) {
    var ptr0 = utf8Encode(arg1, realloc0, memory0);
    var len0 = utf8EncodedLen;
    _debugLog('[iface="df:browser/api@0.1.0", function="execute"][Instruction::CallWasm] enter', {
      funcName: 'execute',
      paramCount: 3,
      async: false,
      postReturn: true,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010Execute');
    const ret = api010Execute(toUint32(arg0), ptr0, len0);
    endCurrentTask(0);
    var ptr1 = dataView(memory0).getUint32(ret + 0, true);
    var len1 = dataView(memory0).getUint32(ret + 4, true);
    var result1 = utf8Decoder.decode(new Uint8Array(memory0.buffer, ptr1, len1));
    _debugLog('[iface="df:browser/api@0.1.0", function="execute"][Instruction::Return]', {
      funcName: 'execute',
      paramCount: 1,
      async: false,
      postReturn: true
    });
    const retCopy = result1;
    
    let cstate = getOrCreateAsyncState(0);
    cstate.mayLeave = false;
    postReturn0(ret);
    cstate.mayLeave = true;
    return retCopy;
    
  }
  let api010RegisterExtensionType;
  
  function registerExtensionType(arg0, arg1, arg2, arg3, arg4, arg5, arg6) {
    var ptr0 = utf8Encode(arg1, realloc0, memory0);
    var len0 = utf8EncodedLen;
    var ptr1 = utf8Encode(arg3, realloc0, memory0);
    var len1 = utf8EncodedLen;
    var ptr2 = utf8Encode(arg4, realloc0, memory0);
    var len2 = utf8EncodedLen;
    var ptr3 = utf8Encode(arg5, realloc0, memory0);
    var len3 = utf8EncodedLen;
    var ptr4 = utf8Encode(arg6, realloc0, memory0);
    var len4 = utf8EncodedLen;
    _debugLog('[iface="df:browser/api@0.1.0", function="register-extension-type"][Instruction::CallWasm] enter', {
      funcName: 'register-extension-type',
      paramCount: 12,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010RegisterExtensionType');
    const ret = api010RegisterExtensionType(toUint32(arg0), ptr0, len0, toInt32(arg2), ptr1, len1, ptr2, len2, ptr3, len3, ptr4, len4);
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="register-extension-type"][Instruction::Return]', {
      funcName: 'register-extension-type',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return ret;
  }
  let api010UnregisterExtensionType;
  
  function unregisterExtensionType(arg0) {
    _debugLog('[iface="df:browser/api@0.1.0", function="unregister-extension-type"][Instruction::CallWasm] enter', {
      funcName: 'unregister-extension-type',
      paramCount: 1,
      async: false,
      postReturn: false,
    });
    const _wasm_call_currentTaskID = startCurrentTask(0, false, 'api010UnregisterExtensionType');
    const ret = api010UnregisterExtensionType(toUint32(arg0));
    endCurrentTask(0);
    _debugLog('[iface="df:browser/api@0.1.0", function="unregister-extension-type"][Instruction::Return]', {
      funcName: 'unregister-extension-type',
      paramCount: 1,
      async: false,
      postReturn: false
    });
    return ret;
  }
  run020Run = exports1['wasi:cli/run@0.2.0#run'];
  api010Init = exports1['df:browser/api@0.1.0#init'];
  api010SessionNew = exports1['df:browser/api@0.1.0#session-new'];
  api010SessionNewWithSpill = exports1['df:browser/api@0.1.0#session-new-with-spill'];
  api010SessionDrop = exports1['df:browser/api@0.1.0#session-drop'];
  api010Execute = exports1['df:browser/api@0.1.0#execute'];
  api010RegisterExtensionType = exports1['df:browser/api@0.1.0#register-extension-type'];
  api010UnregisterExtensionType = exports1['df:browser/api@0.1.0#unregister-extension-type'];
  const api010 = {
    execute: execute,
    init: init,
    registerExtensionType: registerExtensionType,
    sessionDrop: sessionDrop,
    sessionNew: sessionNew,
    sessionNewWithSpill: sessionNewWithSpill,
    unregisterExtensionType: unregisterExtensionType,
    
  };
  const run020 = {
    run: run,
    
  };
  
  return { api: api010, run: run020, 'df:browser/api@0.1.0': api010, 'wasi:cli/run@0.2.0': run020,  };
})();
let promise, resolve, reject;
function runNext (value) {
  try {
    let done;
    do {
      ({ value, done } = gen.next(value));
    } while (!(value instanceof Promise) && !done);
    if (done) {
      if (resolve) return resolve(value);
      else return value;
    }
    if (!promise) promise = new Promise((_resolve, _reject) => (resolve = _resolve, reject = _reject));
    value.then(nextVal => done ? resolve() : runNext(nextVal), reject);
  }
  catch (e) {
    if (reject) reject(e);
    else throw e;
  }
}
const maybeSyncReturn = runNext(null);
return promise || maybeSyncReturn;
}
