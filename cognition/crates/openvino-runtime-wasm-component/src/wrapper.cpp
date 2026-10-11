// Componentized OpenVINO runtime — implementation.
//
// Implements the four exported `host:openvino-runtime/runtime@0.1.0`
// Session methods by calling into libopenvino_c's ov_* C API.
// The Rust `cognition-openvino-adapter-host` crate is the sibling
// pattern; this file mirrors its structure in C++ because
// stable Rust can't emit wasm-eh code and libopenvino_c.a is
// built with -fwasm-exceptions.

#include "openvino_runtime_component_cpp.h"

#include <openvino/c/openvino.h>

#include <cstring>
#include <string>
#include <vector>
#include <utility>

using exports::host::openvino_runtime::runtime::RuntimeError;
using exports::host::openvino_runtime::runtime::Tensor;
using exports::host::openvino_runtime::runtime::TensorData;
using exports::host::openvino_runtime::runtime::NamedTensor;

namespace {

// ── Status name mapping ─────────────────────────────────────────────

const char* status_name(ov_status_e s) {
    switch (s) {
        case 0:   return "OK";
        case -1:  return "GENERAL_ERROR";
        case -2:  return "NOT_IMPLEMENTED";
        case -3:  return "NETWORK_NOT_LOADED";
        case -4:  return "PARAMETER_MISMATCH";
        case -5:  return "NOT_FOUND";
        case -6:  return "OUT_OF_BOUNDS";
        case -7:  return "UNEXPECTED";
        case -8:  return "REQUEST_BUSY";
        case -9:  return "RESULT_NOT_READY";
        case -10: return "NOT_ALLOCATED";
        case -11: return "INFER_NOT_STARTED";
        case -12: return "NETWORK_NOT_READ";
        case -13: return "INFER_CANCELLED";
        case -14: return "INVALID_C_PARAM";
        case -15: return "UNKNOWN_C_ERROR";
        case -16: return "NOT_IMPLEMENT_C_METHOD";
        case -17: return "UNKNOW_EXCEPTION";
        default:  return "UNKNOWN";
    }
}

std::string status_msg(const char* ctx, ov_status_e s) {
    return std::string(ctx) + ": " + status_name(s);
}

// ── Element-type mapping ────────────────────────────────────────────

ov_element_type_e wit_variants_to_ov_type(const decltype(std::declval<TensorData>().variants)& v) {
    if      (std::holds_alternative<TensorData::Float32>(v)) return F32;
    else if (std::holds_alternative<TensorData::Float16>(v)) return F16;
    else if (std::holds_alternative<TensorData::Int32>(v))   return I32;
    else if (std::holds_alternative<TensorData::Int64>(v))   return I64;
    else if (std::holds_alternative<TensorData::Uint8>(v))   return U8;
    else /* Int8 */                                          return I8;
}

// Return a pointer + byte-count for the underlying tensor storage.
// Zero-copy: OpenVINO wraps this pointer via ov_tensor_create_from_host_ptr.
// The caller must keep the source TensorData alive for the lifetime of
// the ov_tensor.
std::pair<const void*, size_t> variants_data_ptr(const decltype(std::declval<TensorData>().variants)& d) {
    if (auto* v = std::get_if<TensorData::Float32>(&d)) return {v->value.data(), v->value.size() * sizeof(float)};
    if (auto* v = std::get_if<TensorData::Float16>(&d)) return {v->value.data(), v->value.size() * sizeof(uint16_t)};
    if (auto* v = std::get_if<TensorData::Int32>(&d))   return {v->value.data(), v->value.size() * sizeof(int32_t)};
    if (auto* v = std::get_if<TensorData::Int64>(&d))   return {v->value.data(), v->value.size() * sizeof(int64_t)};
    if (auto* v = std::get_if<TensorData::Uint8>(&d))   return {v->value.data(), v->value.size()};
    auto* v = std::get_if<TensorData::Int8>(&d);
    return {v->value.data(), v->value.size() * sizeof(int8_t)};
}

// Copy `count` elements of type T from `src` into a freshly-allocated
// wit::vector<T>.  wit::vector has no reserve/push_back; allocate +
// index-fill is its idiom.
template <typename T>
wit::vector<T> copy_to_wit_vec(const T* src, size_t count) {
    auto v = wit::vector<T>::allocate(count);
    for (size_t i = 0; i < count; i++) new (v.data() + i) T(src[i]);
    return v;
}

TensorData ov_type_and_bytes_to_wit(ov_element_type_e et, const uint8_t* bytes, size_t byte_size) {
    TensorData out;
    if (et == F32) {
        out.variants = TensorData::Float32{
            copy_to_wit_vec(reinterpret_cast<const float*>(bytes), byte_size / sizeof(float))};
    } else if (et == F16) {
        out.variants = TensorData::Float16{
            copy_to_wit_vec(reinterpret_cast<const uint16_t*>(bytes), byte_size / sizeof(uint16_t))};
    } else if (et == I32) {
        out.variants = TensorData::Int32{
            copy_to_wit_vec(reinterpret_cast<const int32_t*>(bytes), byte_size / sizeof(int32_t))};
    } else if (et == I64) {
        out.variants = TensorData::Int64{
            copy_to_wit_vec(reinterpret_cast<const int64_t*>(bytes), byte_size / sizeof(int64_t))};
    } else if (et == U8) {
        out.variants = TensorData::Uint8{copy_to_wit_vec(bytes, byte_size)};
    } else /* I8 */ {
        out.variants = TensorData::Int8{
            copy_to_wit_vec(reinterpret_cast<const int8_t*>(bytes), byte_size)};
    }
    return out;
}

} // namespace

// ── The Session resource carrier ────────────────────────────────────

namespace exports { namespace host { namespace openvino_runtime { namespace runtime {

// Backing store — owns every C handle for one loaded model.
// Session (in the header) holds a SessionState* member; Session's
// destructor deletes the SessionState which fires this ~SessionState.
struct SessionState {
    ov_core_t*           core    = nullptr;
    ov_model_t*          model   = nullptr;
    ov_compiled_model_t* compiled = nullptr;
    ov_infer_request_t*  request = nullptr;
    wit::vector<wit::string> input_names;
    wit::vector<wit::string> output_names;

    ~SessionState() {
        if (request) ov_infer_request_free(request);
        if (compiled) ov_compiled_model_free(compiled);
        if (model)   ov_model_free(model);
        if (core)    ov_core_free(core);
    }
};

Session::~Session() {
    delete state;
}

} } } }

// ── Exported implementations ────────────────────────────────────────

namespace exports { namespace host { namespace openvino_runtime { namespace runtime {

// Helper: enumerate port names via the C API.
static bool enumerate_port_names(ov_compiled_model_t* compiled,
                                 bool inputs,
                                 wit::vector<wit::string>& out,
                                 std::string& err) {
    size_t n = 0;
    ov_status_e s = inputs
        ? ov_compiled_model_inputs_size(compiled, &n)
        : ov_compiled_model_outputs_size(compiled, &n);
    if (s != 0) { err = status_msg(inputs ? "inputs_size" : "outputs_size", s); return false; }
    // wit::vector has no push_back — pre-allocate + placement-new
    out = wit::vector<wit::string>::allocate(n);
    for (size_t i = 0; i < n; i++) {
        ov_output_const_port_t* port = nullptr;
        s = inputs
            ? ov_compiled_model_input_by_index(compiled, i, &port)
            : ov_compiled_model_output_by_index(compiled, i, &port);
        if (s != 0) { err = status_msg("port_by_index", s); return false; }
        char* name_ptr = nullptr;
        s = ov_port_get_any_name(port, &name_ptr);
        ov_output_const_port_free(port);
        if (s != 0) { err = status_msg("port_get_any_name", s); return false; }
        new (out.data() + i) wit::string(wit::string::from_view(std::string_view(name_ptr)));
        ov_free(name_ptr);
    }
    return true;
}

std::expected<Session::Owned, RuntimeError>
Session::Load(wit::vector<uint8_t> model_bytes, wit::string device) {
    Session* self = new Session();
    SessionState& state = *(self->state = new SessionState());

    // Core
    ov_status_e s = ov_core_create(&state.core);
    if (s != 0) {
        delete self;
        return std::unexpected(RuntimeError{RuntimeError::InternalError{
            wit::string::from_view(status_msg("ov_core_create", s))}});
    }

    // Read model (ONNX bytes, weights = NULL)
    s = ov_core_read_model_from_memory_buffer(
        state.core,
        reinterpret_cast<const char*>(model_bytes.data()),
        model_bytes.size(),
        nullptr,
        &state.model);
    if (s != 0) {
        delete self;
        return std::unexpected(RuntimeError{RuntimeError::InvalidModel{
            wit::string::from_view(status_msg("ov_core_read_model_from_memory_buffer", s))}});
    }

    // Compile for device
    std::string device_str(device.get_view());
    s = ov_core_compile_model(state.core, state.model, device_str.c_str(), 0, &state.compiled);
    if (s != 0) {
        delete self;
        return std::unexpected(RuntimeError{RuntimeError::InvalidModel{
            wit::string::from_view(status_msg("ov_core_compile_model", s))}});
    }

    // Create infer request
    s = ov_compiled_model_create_infer_request(state.compiled, &state.request);
    if (s != 0) {
        delete self;
        return std::unexpected(RuntimeError{RuntimeError::InternalError{
            wit::string::from_view(status_msg("ov_compiled_model_create_infer_request", s))}});
    }

    // Cache input/output names
    std::string err;
    if (!enumerate_port_names(state.compiled, true, state.input_names, err) ||
        !enumerate_port_names(state.compiled, false, state.output_names, err)) {
        delete self;
        return std::unexpected(RuntimeError{RuntimeError::InternalError{
            wit::string::from_view(err)}});
    }

    return Session::Owned(self);
}

// Return a fresh copy of the cached names.  wit::vector's copy
// semantics are delete'd so we build a new vector and fill it.
static wit::vector<wit::string> copy_names(const wit::vector<wit::string>& src) {
    auto out = wit::vector<wit::string>::allocate(src.size());
    for (size_t i = 0; i < src.size(); i++) {
        new (out.data() + i) wit::string(wit::string::from_view(src[i].get_view()));
    }
    return out;
}

wit::vector<wit::string> Session::InputNames() {
    return copy_names(this->state->input_names);
}

wit::vector<wit::string> Session::OutputNames() {
    return copy_names(this->state->output_names);
}

// Cleanup helpers for the partial state built during Run().
static void free_input_side(std::vector<ov_tensor_t*>& tensors,
                            std::vector<ov_shape_t>& shapes) {
    for (auto* t : tensors) ov_tensor_free(t);
    for (auto& sh : shapes) ov_shape_free(&sh);
}

std::expected<wit::vector<NamedTensor>, RuntimeError>
Session::Run(wit::vector<NamedTensor> inputs) {
    SessionState& state = *this->state;

    // Validate input names against the cached list first.
    for (size_t i = 0; i < inputs.size(); i++) {
        bool found = false;
        std::string want(inputs[i].name.get_view());
        for (size_t j = 0; j < state.input_names.size(); j++) {
            if (std::string(state.input_names[j].get_view()) == want) {
                found = true; break;
            }
        }
        if (!found) {
            return std::unexpected(RuntimeError{{RuntimeError::InvalidInput{
                wit::string::from_view("no such input: " + want)}}});
        }
    }

    // Build ov_tensor_t for each input.  Zero-copy: source data
    // stays alive in `inputs` for the whole function scope.
    std::vector<ov_tensor_t*> tensors;
    std::vector<ov_shape_t>   shapes;
    tensors.reserve(inputs.size());
    shapes.reserve(inputs.size());

    for (size_t i = 0; i < inputs.size(); i++) {
        auto& nt = inputs[i];
        std::vector<int64_t> dims_i64(nt.value.shape.size());
        for (size_t k = 0; k < nt.value.shape.size(); k++) dims_i64[k] = nt.value.shape[k];

        ov_shape_t shape{};
        ov_status_e s = ov_shape_create(static_cast<int64_t>(dims_i64.size()), dims_i64.data(), &shape);
        if (s != 0) {
            free_input_side(tensors, shapes);
            return std::unexpected(RuntimeError{{RuntimeError::InvalidInput{
                wit::string::from_view(status_msg("ov_shape_create", s))}}});
        }
        shapes.push_back(shape);

        auto [ptr, byte_len] = variants_data_ptr(nt.value.data.variants);
        ov_element_type_e etype = wit_variants_to_ov_type(nt.value.data.variants);

        ov_tensor_t* tensor = nullptr;
        s = ov_tensor_create_from_host_ptr(etype, shape, const_cast<void*>(ptr), &tensor);
        if (s != 0) {
            free_input_side(tensors, shapes);
            return std::unexpected(RuntimeError{{RuntimeError::InvalidInput{
                wit::string::from_view(status_msg("ov_tensor_create_from_host_ptr", s))}}});
        }
        tensors.push_back(tensor);

        std::string name(nt.name.get_view());
        s = ov_infer_request_set_tensor(state.request, name.c_str(), tensor);
        if (s != 0) {
            free_input_side(tensors, shapes);
            return std::unexpected(RuntimeError{{RuntimeError::InvalidInput{
                wit::string::from_view(status_msg("ov_infer_request_set_tensor", s))}}});
        }
    }

    ov_status_e s = ov_infer_request_infer(state.request);

    // Free input tensors + shapes regardless of infer result.
    free_input_side(tensors, shapes);

    if (s != 0) {
        return std::unexpected(RuntimeError{{RuntimeError::ExecutionFailed{
            wit::string::from_view(status_msg("ov_infer_request_infer", s))}}});
    }

    // Extract outputs by index; recover names from the cached list.
    // wit::vector has no push_back — pre-allocate + placement-new.
    auto result = wit::vector<NamedTensor>::allocate(state.output_names.size());
    for (size_t i = 0; i < state.output_names.size(); i++) {
        ov_tensor_t* out = nullptr;
        s = ov_infer_request_get_output_tensor_by_index(state.request, i, &out);
        if (s != 0) {
            return std::unexpected(RuntimeError{{RuntimeError::ExecutionFailed{
                wit::string::from_view(status_msg("get_output_tensor", s))}}});
        }
        ov_element_type_e etype;
        ov_tensor_get_element_type(out, &etype);
        ov_shape_t sh{};
        ov_tensor_get_shape(out, &sh);
        size_t byte_size = 0;
        ov_tensor_get_byte_size(out, &byte_size);
        void* data_ptr_v = nullptr;
        ov_tensor_data(out, &data_ptr_v);

        auto shape_u32 = wit::vector<uint32_t>::allocate(static_cast<size_t>(sh.rank));
        for (int64_t k = 0; k < sh.rank; k++) shape_u32.data()[k] = static_cast<uint32_t>(sh.dims[k]);
        ov_shape_free(&sh);

        // Fully-initialize NamedTensor via aggregate ctor — no
        // default constructor on wit::string means the piecewise-
        // assignment idiom doesn't compile.
        new (result.data() + i) NamedTensor{
            wit::string::from_view(state.output_names[i].get_view()),
            Tensor{
                std::move(shape_u32),
                ov_type_and_bytes_to_wit(etype,
                    reinterpret_cast<const uint8_t*>(data_ptr_v), byte_size)}};

        ov_tensor_free(out);
    }
    return result;
}

// Session's Dtor / ResourceNew / ResourceRep / ResourceDrop are
// declared in Session.h; ResourceNew/Rep/Drop are DEFINED by the
// auto-generated openvino_runtime_component.cpp (lines 572-580),
// and Dtor is an inline `delete self` on the header side.  Nothing
// to define here — the C-handle cleanup runs in ~Session (defined
// above, delegates to `delete state` → ~SessionState).

} } } }
