// Auto-included by both src/tier.rs and build.rs.  DO NOT put
// anything here that isn't a plain `const &[&str]` — the file
// is `include!`d from a build-script context that has no
// access to the crate's other modules.
//
// If you need to add a symbol, drop it into the right tier
// list and rerun `cargo test -p wasi-opencl-litert-shim`;
// the tier tests + the build-script codegen both pick it up.

const TIER_1_SYMBOLS: &[&str] = &[
    // Platform / device probe.
    "clGetPlatformIDs",
    "clGetPlatformInfo",
    "clGetDeviceIDs",
    "clGetDeviceInfo",
    // Context + command queue lifecycle.
    "clCreateContext",
    "clRetainContext",
    "clReleaseContext",
    "clCreateCommandQueue",
    "clCreateCommandQueueWithProperties",
    "clRetainCommandQueue",
    "clReleaseCommandQueue",
    "clGetCommandQueueInfo",
    // Buffer + image lifecycle.
    "clCreateBuffer",
    "clCreateImage",
    "clRetainMemObject",
    "clReleaseMemObject",
    "clGetMemObjectInfo",
    "clGetImageInfo",
    // Program compile + link.
    "clCreateProgramWithSource",
    "clCreateProgramWithBinary",
    "clBuildProgram",
    "clRetainProgram",
    "clReleaseProgram",
    "clGetProgramInfo",
    "clGetProgramBuildInfo",
    // Kernel lifecycle + arg binding.
    "clCreateKernel",
    "clRetainKernel",
    "clReleaseKernel",
    "clGetKernelInfo",
    "clSetKernelArg",
    // Dispatch + sync.
    "clEnqueueNDRangeKernel",
    "clEnqueueReadBuffer",
    "clEnqueueWriteBuffer",
    "clEnqueueReadImage",
    "clEnqueueWriteImage",
    "clEnqueueCopyBuffer",
    "clEnqueueCopyImage",
    "clFinish",
    "clFlush",
    // Event handles for out-of-order dispatch.
    "clCreateUserEvent",
    "clRetainEvent",
    "clReleaseEvent",
    "clGetEventInfo",
    "clSetUserEventStatus",
    "clWaitForEvents",
];

const TIER_2_SYMBOLS: &[&str] = &[
    // Sampler + pipe (larger op set).
    "clCreateSampler",
    "clCreateSamplerWithProperties",
    "clRetainSampler",
    "clReleaseSampler",
    "clGetSamplerInfo",
    "clCreatePipe",
    "clGetPipeInfo",
    // Kernel introspection.
    "clCreateKernelsInProgram",
    "clGetKernelArgInfo",
    "clGetKernelWorkGroupInfo",
    "clSetKernelExecInfo",
    // Sub-buffer + copy variants.
    "clCreateSubBuffer",
    "clEnqueueCopyBufferRect",
    "clEnqueueCopyBufferToImage",
    "clEnqueueCopyImageToBuffer",
    "clEnqueueReadBufferRect",
    "clEnqueueWriteBufferRect",
    "clEnqueueFillBuffer",
    "clEnqueueFillImage",
    // Map / unmap.
    "clEnqueueMapBuffer",
    "clEnqueueMapImage",
    "clEnqueueUnmapMemObject",
    // Barriers + markers.
    "clEnqueueBarrier",
    "clEnqueueBarrierWithWaitList",
    "clEnqueueMarker",
    "clEnqueueMarkerWithWaitList",
    "clEnqueueMigrateMemObjects",
    "clEnqueueWaitForEvents",
    // Event callbacks + profiling.
    "clSetEventCallback",
    "clGetEventProfilingInfo",
    "clSetMemObjectDestructorCallback",
    // Program link + built-ins.
    "clCompileProgram",
    "clLinkProgram",
    "clCreateProgramWithBuiltInKernels",
    // Context by type + sub-devices.
    "clCreateContextFromType",
    "clCreateSubDevices",
    "clRetainDevice",
    "clReleaseDevice",
    "clGetContextInfo",
    "clGetSupportedImageFormats",
    // Command buffer KHR extension (LiteRT uses on Android L+).
    "clCreateCommandBufferKHR",
    "clFinalizeCommandBufferKHR",
    "clEnqueueCommandBufferKHR",
    "clGetCommandBufferInfoKHR",
    "clRetainCommandBufferKHR",
    "clReleaseCommandBufferKHR",
    "clCommandNDRangeKernelKHR",
];

const TIER_3_SYMBOLS: &[&str] = &[
    // SVM (Shared Virtual Memory) — no WebGPU equivalent.
    "clSVMAlloc",
    "clSVMFree",
    "clEnqueueSVMFree",
    "clEnqueueSVMMap",
    "clEnqueueSVMUnmap",
    "clEnqueueSVMMemcpy",
    "clEnqueueSVMMemFill",
    "clSetKernelArgSVMPointer",
    // GL / EGL sharing extensions — no browser bridge.
    "clCreateFromGLBuffer",
    "clCreateFromGLTexture",
    "clEnqueueAcquireGLObjects",
    "clEnqueueReleaseGLObjects",
    "clCreateFromEGLImageKHR",
    "clCreateEventFromEGLSyncKHR",
    "clEnqueueAcquireEGLObjectsKHR",
    "clEnqueueReleaseEGLObjectsKHR",
    // Semaphore KHR extension — LiteRT uses on Vulkan interop
    // paths only, out of scope.
    "clCreateSemaphoreWithPropertiesKHR",
    "clEnqueueSignalSemaphoresKHR",
    "clEnqueueWaitSemaphoresKHR",
    // Legacy / obsolete.
    "clEnqueueTask",
    "clEnqueueNativeKernel",
    "clUnloadCompiler",
    "clUnloadPlatformCompiler",
    // ARM extension.
    "clImportMemoryARM",
    // Extension-function trampoline.
    "clGetExtensionFunctionAddress",
    "clGetExtensionFunctionAddressForPlatform",
];
