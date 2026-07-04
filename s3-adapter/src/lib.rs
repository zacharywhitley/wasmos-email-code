// s3-adapter: implements zerofs:component/object-store by delegating to the
// s3-wasm component's s3-base interface. Config (bucket, endpoint, region,
// credentials) comes from environment variables.

#[allow(warnings)]
mod bindings;

// Exported interface (what ZeroFS imports).
use bindings::exports::zerofs::component::object_store::{
    Guest, ObjectMeta, PutMode, PutResult, StoreError,
};

// Imported S3 client interface + its types.
use bindings::component::s3_wasm::s3_base as s3;
use bindings::component::s3_wasm::s3_types as s3t;

// Imported environment.
use bindings::wasi::cli::environment;

/// Adapter configuration resolved from environment variables.
struct Config {
    endpoint: s3t::EndpointConfig,
    credentials: s3t::Credentials,
    bucket: String,
}

fn env_get(vars: &[(String, String)], key: &str) -> Option<String> {
    vars.iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.clone())
}

fn load_config() -> Result<Config, StoreError> {
    let vars = environment::get_environment();

    let bucket = env_get(&vars, "ZEROFS_S3_BUCKET").ok_or_else(|| {
        StoreError::Other("ZEROFS_S3_BUCKET not set".to_string())
    })?;
    let url = env_get(&vars, "ZEROFS_S3_ENDPOINT").ok_or_else(|| {
        StoreError::Other("ZEROFS_S3_ENDPOINT not set".to_string())
    })?;
    let region = env_get(&vars, "ZEROFS_S3_REGION").unwrap_or_else(|| "us-east-1".to_string());
    let access_key_id = env_get(&vars, "AWS_ACCESS_KEY_ID").ok_or_else(|| {
        StoreError::Other("AWS_ACCESS_KEY_ID not set".to_string())
    })?;
    let secret_access_key = env_get(&vars, "AWS_SECRET_ACCESS_KEY").ok_or_else(|| {
        StoreError::Other("AWS_SECRET_ACCESS_KEY not set".to_string())
    })?;
    let session_token = env_get(&vars, "AWS_SESSION_TOKEN");

    // Default to path-style addressing: required for MinIO and most
    // S3-compatible services reached by raw endpoint URL.
    let path_style = env_get(&vars, "ZEROFS_S3_PATH_STYLE")
        .map(|v| v != "false" && v != "0")
        .unwrap_or(true);

    Ok(Config {
        endpoint: s3t::EndpointConfig {
            url,
            region,
            path_style,
        },
        credentials: s3t::Credentials {
            access_key_id,
            secret_access_key,
            session_token,
        },
        bucket,
    })
}

/// Map an s3-wasm error onto an object-store store-error.
fn map_error(e: s3t::Error) -> StoreError {
    match e {
        s3t::Error::NoSuchKey => StoreError::NotFound("no such key".to_string()),
        s3t::Error::NoSuchBucket => {
            StoreError::NotFound("no such bucket".to_string())
        }
        s3t::Error::AccessDenied => {
            StoreError::Other("access denied".to_string())
        }
        s3t::Error::InvalidBucketName => {
            StoreError::Other("invalid bucket name".to_string())
        }
        s3t::Error::InvalidRequest(m) => {
            StoreError::Other(format!("invalid request: {m}"))
        }
        s3t::Error::NetworkError(m) => StoreError::Other(format!("network error: {m}")),
        s3t::Error::ParseError(m) => StoreError::Other(format!("parse error: {m}")),
        s3t::Error::Internal(m) => StoreError::Other(format!("internal: {m}")),
    }
}

/// Convert an S3 object-metadata + key into an object-store object-meta.
fn to_object_meta(location: String, meta: &s3t::ObjectMetadata) -> ObjectMeta {
    ObjectMeta {
        location,
        size: meta.content_length.unwrap_or(0),
        // s3-wasm exposes last-modified as Unix-epoch seconds; object-store
        // wants nanoseconds.
        last_modified_ns: meta
            .last_modified
            .map(|s| (s as i64).saturating_mul(1_000_000_000))
            .unwrap_or(0),
        e_tag: meta.etag.clone(),
        version: None,
    }
}

struct Component;

impl Guest for Component {
    fn get(path: String) -> Result<Vec<u8>, StoreError> {
        let cfg = load_config()?;
        let out = s3::get_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &path,
            None,
        )
        .map_err(map_error)?;
        Ok(out.body)
    }

    fn get_range(path: String, offset: u64, length: u64) -> Result<Vec<u8>, StoreError> {
        let cfg = load_config()?;
        // S3 Range header is inclusive: bytes=offset-(offset+length-1).
        let end = offset.saturating_add(length).saturating_sub(1);
        let options = s3t::GetObjectOptions {
            range: Some((offset, end)),
            if_match: None,
            if_none_match: None,
        };
        let out = s3::get_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &path,
            Some(&options),
        )
        .map_err(map_error)?;
        Ok(out.body)
    }

    fn head(path: String) -> Result<ObjectMeta, StoreError> {
        let cfg = load_config()?;
        let out = s3::head_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &path,
        )
        .map_err(map_error)?;
        Ok(to_object_meta(path, &out.metadata))
    }

    fn put(path: String, data: Vec<u8>, mode: PutMode) -> Result<PutResult, StoreError> {
        let cfg = load_config()?;

        match mode {
            PutMode::Overwrite => {}
            PutMode::Create => {
                // s3-wasm's put-object has no If-None-Match option, so emulate
                // create semantics with a head-then-put. This is racy on a
                // single node (a concurrent writer between the head and the put
                // is not detected); acceptable for the current single-node
                // deployment. Documented limitation.
                match s3::head_object(
                    &cfg.endpoint,
                    &cfg.credentials,
                    &cfg.bucket,
                    &path,
                ) {
                    Ok(_) => {
                        return Err(StoreError::AlreadyExists(path));
                    }
                    Err(s3t::Error::NoSuchKey) => { /* absent: proceed */ }
                    Err(e) => return Err(map_error(e)),
                }
            }
            PutMode::Update(_) => {
                // Conditional (If-Match / version) updates require an
                // If-Match-capable put, which s3-wasm's put-object does not
                // expose. Report as unimplemented rather than silently
                // overwriting.
                return Err(StoreError::NotImplemented(
                    "conditional update (put-mode::update) not supported by s3-wasm put-object"
                        .to_string(),
                ));
            }
        }

        let out = s3::put_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &path,
            &data,
            None,
        )
        .map_err(map_error)?;
        Ok(PutResult {
            e_tag: Some(out.etag),
            version: None,
        })
    }

    fn delete(path: String) -> Result<(), StoreError> {
        let cfg = load_config()?;
        // object-store's delete succeeds even if the object is absent.
        match s3::delete_object(&cfg.endpoint, &cfg.credentials, &cfg.bucket, &path) {
            Ok(()) => Ok(()),
            Err(s3t::Error::NoSuchKey) => Ok(()),
            Err(e) => Err(map_error(e)),
        }
    }

    fn list_objects(prefix: Option<String>) -> Result<Vec<ObjectMeta>, StoreError> {
        let cfg = load_config()?;
        let mut results = Vec::new();
        let mut continuation_token: Option<String> = None;

        loop {
            let options = s3t::ListObjectsOptions {
                prefix: prefix.clone(),
                // Recursive listing, no delimiter grouping.
                delimiter: None,
                max_keys: None,
                continuation_token: continuation_token.clone(),
            };
            let out = s3::list_objects(
                &cfg.endpoint,
                &cfg.credentials,
                &cfg.bucket,
                Some(&options),
            )
            .map_err(map_error)?;

            for obj in out.objects {
                results.push(ObjectMeta {
                    location: obj.key,
                    size: obj.size,
                    last_modified_ns: obj
                        .last_modified
                        .map(|s| (s as i64).saturating_mul(1_000_000_000))
                        .unwrap_or(0),
                    e_tag: obj.etag,
                    version: None,
                });
            }

            if out.is_truncated {
                if out.next_continuation_token.is_some() {
                    continuation_token = out.next_continuation_token;
                    continue;
                }
            }
            break;
        }

        Ok(results)
    }

    fn copy(source: String, dest: String) -> Result<(), StoreError> {
        let cfg = load_config()?;
        s3::copy_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &source,
            &cfg.bucket,
            &dest,
        )
        .map_err(map_error)?;
        Ok(())
    }

    fn copy_if_not_exists(source: String, dest: String) -> Result<(), StoreError> {
        let cfg = load_config()?;
        // s3-wasm's copy-object is unconditional. Emulate the not-exists guard
        // with a head on the destination first. Racy on a single node, same
        // caveat as put(create).
        match s3::head_object(&cfg.endpoint, &cfg.credentials, &cfg.bucket, &dest) {
            Ok(_) => return Err(StoreError::AlreadyExists(dest)),
            Err(s3t::Error::NoSuchKey) => { /* absent: proceed */ }
            Err(e) => return Err(map_error(e)),
        }
        s3::copy_object(
            &cfg.endpoint,
            &cfg.credentials,
            &cfg.bucket,
            &source,
            &cfg.bucket,
            &dest,
        )
        .map_err(map_error)?;
        Ok(())
    }
}

bindings::export!(Component with_types_in bindings);
