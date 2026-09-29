#[allow(warnings)]
mod bindings;

use bindings::aws::sigv4::signer;
use bindings::aws::sigv4::types::{
    Credentials as SigV4Credentials, SigningConfig, SigningRequest,
};
use bindings::exports::component::s3_wasm::s3_aws::{
    AwsConfig, Credentials as AwsCredentials, Error as AwsError, Guest as S3AwsGuest,
    PresignOptions, PresignedUrl, RestoreTier, SelectInputFormat, SelectOutputFormat, Tag,
};
use bindings::exports::component::s3_wasm::s3_base::{
    Credentials, EndpointConfig, Error, GetObjectOptions, GetObjectOutput, Guest as S3BaseGuest,
    HeadObjectOutput, ListObjectsOptions, ListObjectsOutput, PutObjectOptions, PutObjectOutput,
};
use bindings::exports::component::s3_wasm::s3_types::{ObjectInfo, ObjectMetadata};
use bindings::wasi::clocks::wall_clock;
use bindings::wasi::http::outgoing_handler;
use bindings::wasi::http::types::{Fields, Method, OutgoingBody, OutgoingRequest, Scheme};
use bindings::wasi::io::streams::StreamError;

struct Component;

// Helper to convert endpoint config to URL parts
fn build_endpoint(
    endpoint: &EndpointConfig,
    bucket: &str,
    path: &str,
    query: &[(String, String)],
) -> Result<(String, Scheme, String, String), Error> {
    let base_url = &endpoint.url;

    let (scheme, rest) = if base_url.starts_with("https://") {
        (Scheme::Https, &base_url[8..])
    } else if base_url.starts_with("http://") {
        (Scheme::Http, &base_url[7..])
    } else {
        return Err(Error::InvalidRequest("Invalid endpoint URL".to_string()));
    };

    let (host, authority, full_path) = if bucket.is_empty() {
        let host = rest.split('/').next().unwrap_or(rest).to_string();
        (host.clone(), host, "/".to_string())
    } else if endpoint.path_style {
        let host = rest.split('/').next().unwrap_or(rest).to_string();
        let full_path = format!("/{}{}", bucket, path);
        (host.clone(), host, full_path)
    } else {
        let host = format!("{}.{}", bucket, rest);
        (host.clone(), host, path.to_string())
    };

    let path_and_query = if query.is_empty() {
        full_path
    } else {
        let qs: Vec<String> = query
            .iter()
            .map(|(k, v)| {
                if v.is_empty() {
                    k.clone()
                } else {
                    format!("{}={}", k, v)
                }
            })
            .collect();
        format!("{}?{}", full_path, qs.join("&"))
    };

    Ok((host, scheme, authority, path_and_query))
}

// Make an HTTP request
fn make_request(
    method: &str,
    scheme: &Scheme,
    authority: &str,
    path_and_query: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), Error> {
    let header_entries: Vec<(String, Vec<u8>)> = headers
        .iter()
        .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
        .collect();

    let fields = Fields::from_list(&header_entries)
        .map_err(|e| Error::NetworkError(format!("Failed to create headers: {:?}", e)))?;

    let request = OutgoingRequest::new(fields);

    let http_method = match method.to_uppercase().as_str() {
        "GET" => Method::Get,
        "PUT" => Method::Put,
        "POST" => Method::Post,
        "DELETE" => Method::Delete,
        "HEAD" => Method::Head,
        _ => Method::Other(method.to_string()),
    };

    request
        .set_method(&http_method)
        .map_err(|_| Error::NetworkError("Failed to set method".to_string()))?;
    request
        .set_scheme(Some(scheme))
        .map_err(|_| Error::NetworkError("Failed to set scheme".to_string()))?;
    request
        .set_authority(Some(authority))
        .map_err(|_| Error::NetworkError("Failed to set authority".to_string()))?;
    request
        .set_path_with_query(Some(path_and_query))
        .map_err(|_| Error::NetworkError("Failed to set path".to_string()))?;

    if let Some(data) = body {
        let outgoing_body = request
            .body()
            .map_err(|_| Error::NetworkError("Failed to get body".to_string()))?;

        let stream = outgoing_body
            .write()
            .map_err(|_| Error::NetworkError("Failed to get body stream".to_string()))?;

        let mut offset = 0;
        while offset < data.len() {
            let chunk_size = core::cmp::min(4096, data.len() - offset);
            let chunk = &data[offset..offset + chunk_size];

            stream
                .blocking_write_and_flush(chunk)
                .map_err(|e| Error::NetworkError(format!("Failed to write body: {:?}", e)))?;

            offset += chunk_size;
        }

        drop(stream);
        OutgoingBody::finish(outgoing_body, None)
            .map_err(|e| Error::NetworkError(format!("Failed to finish body: {:?}", e)))?;
    }

    let future_response = outgoing_handler::handle(request, None)
        .map_err(|e| Error::NetworkError(format!("Failed to send request: {:?}", e)))?;

    let response = loop {
        if let Some(result) = future_response.get() {
            break result
                .map_err(|_| Error::NetworkError("Response future error".to_string()))?
                .map_err(|e| Error::NetworkError(format!("HTTP error: {:?}", e)))?;
        }
        future_response.subscribe().block();
    };

    let status = response.status();

    let response_headers: Vec<(String, String)> = response
        .headers()
        .entries()
        .iter()
        .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v).to_string()))
        .collect();

    let incoming_body = response
        .consume()
        .map_err(|_| Error::NetworkError("Failed to get response body".to_string()))?;

    let stream = incoming_body
        .stream()
        .map_err(|_| Error::NetworkError("Failed to get response stream".to_string()))?;

    let mut body_data = Vec::new();
    loop {
        match stream.blocking_read(65536) {
            Ok(chunk) => {
                if chunk.is_empty() {
                    break;
                }
                body_data.extend_from_slice(&chunk);
            }
            Err(StreamError::Closed) => break,
            Err(e) => return Err(Error::NetworkError(format!("Failed to read response: {:?}", e))),
        }
    }

    Ok((status, response_headers, body_data))
}

// Sign and make a request
fn signed_request(
    endpoint: &EndpointConfig,
    credentials: &Credentials,
    method: &str,
    bucket: &str,
    key: Option<&str>,
    query: &[(String, String)],
    body: Option<&[u8]>,
    extra_headers: &[(String, String)],
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), Error> {
    let path = match key {
        Some(k) => format!("/{}", k),
        None => "/".to_string(),
    };

    let (host, scheme, authority, path_and_query) = build_endpoint(endpoint, bucket, &path, query)?;

    let timestamp = wall_clock::now().seconds;
    let payload = body.unwrap_or(&[]);

    let mut sign_headers: Vec<(String, String)> = vec![("host".to_string(), host.clone())];
    for (k, v) in extra_headers {
        sign_headers.push((k.clone(), v.clone()));
    }

    // Anonymous S3 access: empty access-key-id + empty secret-access-key
    // is the widely-used convention (matches aws-sdk-rust
    // `Credentials::new("", "", ...)` and object_store
    // `.with_skip_signature(true)`). Real AWS S3 returns HTTP 400 for
    // an anonymous request that carries an `Authorization` header
    // signed with empty keys, so we must skip signing entirely and
    // emit no `Authorization`, no `x-amz-date`, and no
    // `x-amz-content-sha256`. Public buckets (e.g. noaa-goes16) accept
    // an unsigned GET/HEAD with just Host.
    //
    // Same host-header-strip note as below applies: wasi:http reserves
    // the Host header (see wasmtime-wasi-http's
    // DEFAULT_FORBIDDEN_HEADERS); the wire-side Host is set by
    // `OutgoingRequest::set_authority` in `make_request`.
    let is_anonymous =
        credentials.access_key_id.is_empty() && credentials.secret_access_key.is_empty();
    if is_anonymous {
        let headers: Vec<(String, String)> = sign_headers
            .into_iter()
            .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
            .collect();
        return make_request(method, &scheme, &authority, &path_and_query, &headers, body);
    }

    let sigv4_creds = SigV4Credentials {
        access_key_id: credentials.access_key_id.clone(),
        secret_access_key: credentials.secret_access_key.clone(),
        session_token: credentials.session_token.clone(),
    };

    let signing_config = SigningConfig {
        region: endpoint.region.clone(),
        service: "s3".to_string(),
    };

    let signing_request = SigningRequest {
        method: method.to_string(),
        uri: path.clone(),
        query_params: query.to_vec(),
        headers: sign_headers.clone(),
        payload: payload.to_vec(),
    };

    let signed = signer::sign_request(&sigv4_creds, &signing_config, &signing_request, timestamp)
        .map_err(|e| Error::AccessDenied)?;

    // NOTE: `host` MUST be part of the SigV4 canonical request (and it
    // was, in `sign_headers` above), but wasi:http reserves the Host
    // header and rejects it in `Fields::from_list` (see
    // wasmtime-wasi-http's DEFAULT_FORBIDDEN_HEADERS). The wire-side
    // Host is added by the host runtime from `OutgoingRequest::set_authority`
    // in `make_request`, so we strip our own "host" entry here before
    // building the outgoing header list.
    let mut headers: Vec<(String, String)> = sign_headers
        .into_iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
        .collect();
    headers.push(("x-amz-date".to_string(), signed.x_amz_date));
    headers.push((
        "x-amz-content-sha256".to_string(),
        signed.x_amz_content_sha256,
    ));
    headers.push(("authorization".to_string(), signed.authorization));
    if let Some(token) = signed.x_amz_security_token {
        headers.push(("x-amz-security-token".to_string(), token));
    }

    make_request(method, &scheme, &authority, &path_and_query, &headers, body)
}

fn get_header(headers: &[(String, String)], name: &str) -> Option<String> {
    headers
        .iter()
        .find(|(k, _)| k.to_lowercase() == name.to_lowercase())
        .map(|(_, v)| v.clone())
}

impl S3BaseGuest for Component {
    fn get_object(
        endpoint: EndpointConfig,
        credentials: Credentials,
        bucket: String,
        key: String,
        _options: Option<GetObjectOptions>,
    ) -> Result<GetObjectOutput, Error> {
        let (status, headers, body) =
            signed_request(&endpoint, &credentials, "GET", &bucket, Some(&key), &[], None, &[])?;

        if status == 404 {
            return Err(Error::NoSuchKey);
        }
        if status >= 400 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        Ok(GetObjectOutput {
            body,
            metadata: ObjectMetadata {
                content_type: get_header(&headers, "content-type"),
                content_length: get_header(&headers, "content-length")
                    .and_then(|s| s.parse().ok()),
                etag: get_header(&headers, "etag"),
                last_modified: None,
                custom: vec![],
            },
        })
    }

    fn put_object(
        endpoint: EndpointConfig,
        credentials: Credentials,
        bucket: String,
        key: String,
        body: Vec<u8>,
        options: Option<PutObjectOptions>,
    ) -> Result<PutObjectOutput, Error> {
        let mut extra_headers = vec![];
        if let Some(opts) = options {
            if let Some(ct) = opts.content_type {
                extra_headers.push(("content-type".to_string(), ct));
            }
        }

        let (status, headers, _) = signed_request(
            &endpoint,
            &credentials,
            "PUT",
            &bucket,
            Some(&key),
            &[],
            Some(&body),
            &extra_headers,
        )?;

        if status >= 400 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        Ok(PutObjectOutput {
            etag: get_header(&headers, "etag").unwrap_or_default(),
        })
    }

    fn delete_object(
        endpoint: EndpointConfig,
        credentials: Credentials,
        bucket: String,
        key: String,
    ) -> Result<(), Error> {
        let (status, _, _) =
            signed_request(&endpoint, &credentials, "DELETE", &bucket, Some(&key), &[], None, &[])?;

        if status >= 400 && status != 404 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        Ok(())
    }

    fn head_object(
        endpoint: EndpointConfig,
        credentials: Credentials,
        bucket: String,
        key: String,
    ) -> Result<HeadObjectOutput, Error> {
        let (status, headers, _) =
            signed_request(&endpoint, &credentials, "HEAD", &bucket, Some(&key), &[], None, &[])?;

        if status == 404 {
            return Err(Error::NoSuchKey);
        }
        if status >= 400 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        Ok(HeadObjectOutput {
            metadata: ObjectMetadata {
                content_type: get_header(&headers, "content-type"),
                content_length: get_header(&headers, "content-length")
                    .and_then(|s| s.parse().ok()),
                etag: get_header(&headers, "etag"),
                last_modified: None,
                custom: vec![],
            },
        })
    }

    fn list_objects(
        endpoint: EndpointConfig,
        credentials: Credentials,
        bucket: String,
        options: Option<ListObjectsOptions>,
    ) -> Result<ListObjectsOutput, Error> {
        let mut query = vec![("list-type".to_string(), "2".to_string())];
        if let Some(opts) = options {
            if let Some(prefix) = opts.prefix {
                query.push(("prefix".to_string(), prefix));
            }
            if let Some(delimiter) = opts.delimiter {
                query.push(("delimiter".to_string(), delimiter));
            }
            if let Some(max_keys) = opts.max_keys {
                query.push(("max-keys".to_string(), max_keys.to_string()));
            }
            if let Some(token) = opts.continuation_token {
                query.push(("continuation-token".to_string(), token));
            }
        }

        let (status, _, body) =
            signed_request(&endpoint, &credentials, "GET", &bucket, None, &query, None, &[])?;

        if status == 404 {
            return Err(Error::NoSuchBucket);
        }
        if status >= 400 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        // Simple XML parsing for ListBucketResult
        let xml = String::from_utf8_lossy(&body);
        let mut objects = vec![];
        let mut common_prefixes = vec![];
        let mut next_token = None;
        let mut is_truncated = false;

        // Parse <Contents> elements
        for contents in xml.split("<Contents>").skip(1) {
            if let Some(end) = contents.find("</Contents>") {
                let content = &contents[..end];
                let key = extract_xml_value(content, "Key").unwrap_or_default();
                let size = extract_xml_value(content, "Size")
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(0);
                let etag = extract_xml_value(content, "ETag");

                objects.push(ObjectInfo {
                    key,
                    size,
                    etag,
                    last_modified: None,
                    storage_class: None,
                });
            }
        }

        // Parse <CommonPrefixes>
        for prefix in xml.split("<CommonPrefixes>").skip(1) {
            if let Some(p) = extract_xml_value(prefix, "Prefix") {
                common_prefixes.push(p);
            }
        }

        if let Some(token) = extract_xml_value(&xml, "NextContinuationToken") {
            next_token = Some(token);
        }

        if extract_xml_value(&xml, "IsTruncated") == Some("true".to_string()) {
            is_truncated = true;
        }

        Ok(ListObjectsOutput {
            objects,
            common_prefixes,
            next_continuation_token: next_token,
            is_truncated,
        })
    }

    fn copy_object(
        endpoint: EndpointConfig,
        credentials: Credentials,
        source_bucket: String,
        source_key: String,
        dest_bucket: String,
        dest_key: String,
    ) -> Result<PutObjectOutput, Error> {
        let copy_source = format!("/{}/{}", source_bucket, source_key);
        let extra_headers = vec![("x-amz-copy-source".to_string(), copy_source)];

        let (status, headers, _) = signed_request(
            &endpoint,
            &credentials,
            "PUT",
            &dest_bucket,
            Some(&dest_key),
            &[],
            None,
            &extra_headers,
        )?;

        if status >= 400 {
            return Err(Error::NetworkError(format!("HTTP {}", status)));
        }

        Ok(PutObjectOutput {
            etag: get_header(&headers, "etag").unwrap_or_default(),
        })
    }
}

fn extract_xml_value(xml: &str, tag: &str) -> Option<String> {
    let start_tag = format!("<{}>", tag);
    let end_tag = format!("</{}>", tag);
    if let Some(start) = xml.find(&start_tag) {
        let value_start = start + start_tag.len();
        if let Some(end) = xml[value_start..].find(&end_tag) {
            return Some(xml[value_start..value_start + end].to_string());
        }
    }
    None
}

impl S3AwsGuest for Component {
    fn presign_url(
        aws_config: AwsConfig,
        credentials: AwsCredentials,
        bucket: String,
        key: String,
        options: PresignOptions,
    ) -> Result<PresignedUrl, AwsError> {
        let timestamp = wall_clock::now().seconds;
        let host = format!("{}.s3.{}.amazonaws.com", bucket, aws_config.region);
        let uri = format!("/{}", key);

        let sigv4_creds = SigV4Credentials {
            access_key_id: credentials.access_key_id.clone(),
            secret_access_key: credentials.secret_access_key.clone(),
            session_token: credentials.session_token.clone(),
        };

        let signing_config = SigningConfig {
            region: aws_config.region.clone(),
            service: "s3".to_string(),
        };

        let presign_opts = bindings::aws::sigv4::types::PresignOptions {
            expires_in: options.expires_in,
        };

        let method = match options.method {
            bindings::exports::component::s3_wasm::s3_aws::PresignMethod::Get => "GET",
            bindings::exports::component::s3_wasm::s3_aws::PresignMethod::Put => "PUT",
        };

        let result = signer::presign_url(
            &sigv4_creds,
            &signing_config,
            method,
            &host,
            &uri,
            &[],
            presign_opts,
            timestamp,
        )
        .map_err(|_| AwsError::Internal("Presigning failed".to_string()))?;

        Ok(PresignedUrl {
            url: result.url,
            expires_at: result.expires_at,
        })
    }

    fn get_object_tagging(
        _aws_config: AwsConfig,
        _credentials: AwsCredentials,
        _bucket: String,
        _key: String,
    ) -> Result<Vec<Tag>, AwsError> {
        Err(AwsError::Internal("Not implemented".to_string()))
    }

    fn put_object_tagging(
        _aws_config: AwsConfig,
        _credentials: AwsCredentials,
        _bucket: String,
        _key: String,
        _tags: Vec<Tag>,
    ) -> Result<(), AwsError> {
        Err(AwsError::Internal("Not implemented".to_string()))
    }

    fn restore_object(
        _aws_config: AwsConfig,
        _credentials: AwsCredentials,
        _bucket: String,
        _key: String,
        _days: u32,
        _tier: RestoreTier,
    ) -> Result<(), AwsError> {
        Err(AwsError::Internal("Not implemented".to_string()))
    }

    fn select_object_content(
        _aws_config: AwsConfig,
        _credentials: AwsCredentials,
        _bucket: String,
        _key: String,
        _expression: String,
        _input_format: SelectInputFormat,
        _output_format: SelectOutputFormat,
    ) -> Result<Vec<u8>, AwsError> {
        Err(AwsError::Internal("Not implemented".to_string()))
    }

    fn get_bucket_location(
        _credentials: AwsCredentials,
        _bucket: String,
    ) -> Result<String, AwsError> {
        Err(AwsError::Internal("Not implemented".to_string()))
    }
}

bindings::export!(Component with_types_in bindings);
