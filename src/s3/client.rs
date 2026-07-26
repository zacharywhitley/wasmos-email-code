use crate::bindings::aws::sigv4::signer;
use crate::bindings::aws::sigv4::types::{Credentials, SigningConfig, SigningRequest};
use crate::bindings::wasi::clocks::wall_clock;
use crate::bindings::wasi::http::outgoing_handler;
use crate::bindings::wasi::http::types::{
    Fields, Method, OutgoingBody, OutgoingRequest, Scheme,
};
use crate::bindings::wasi::io::streams::StreamError;
use crate::config::Config;
use crate::error::S3Error;

/// S3 client for making requests
pub struct S3Client<'a> {
    config: &'a Config,
}

impl<'a> S3Client<'a> {
    /// Create a new S3 client
    pub fn new(config: &'a Config) -> Self {
        Self { config }
    }

    /// Make an S3 request
    pub fn request(
        &self,
        method: &str,
        bucket: &str,
        key: Option<&str>,
        query: &[(String, String)],
        body: Option<&[u8]>,
        extra_headers: &[(String, String)],
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), S3Error> {
        // Build the path
        let path = match key {
            Some(k) => format!("/{}", k),
            None => "/".to_string(),
        };

        // Get host and endpoint
        let (host, scheme, authority, path_and_query) = self.build_endpoint(bucket, &path, query)?;

        // Get current timestamp
        let timestamp = self.get_timestamp();

        // Calculate payload hash using imported signer
        let payload = body.unwrap_or(&[]);
        let _payload_hash = signer::hash_payload(payload);

        // Build headers for signing
        let mut sign_headers: Vec<(String, String)> = vec![
            ("host".to_string(), host.clone()),
        ];

        // Add extra headers to signing
        for (k, v) in extra_headers {
            sign_headers.push((k.clone(), v.clone()));
        }

        // Anonymous S3 access: empty access-key + empty secret-key means
        // skip SigV4 entirely and emit no Authorization header. Real AWS
        // S3 returns HTTP 400 for anonymous requests carrying an
        // Authorization signed with empty keys; public buckets accept an
        // unsigned request with just Host. See lib.rs::signed_request for
        // the mirror of this branch used by the exported WIT interface.
        // wasi:http reserves the Host header (DEFAULT_FORBIDDEN_HEADERS,
        // see 9fc2c80); the wire-side Host is set by
        // OutgoingRequest::set_authority, so strip our own "host" entry
        // before building the outgoing header list.
        if self.config.access_key.is_empty() && self.config.secret_key.is_empty() {
            let headers: Vec<(String, String)> = sign_headers
                .into_iter()
                .filter(|(k, _)| !k.eq_ignore_ascii_case("host"))
                .collect();
            return self.make_http_request(
                method,
                &scheme,
                &authority,
                &path_and_query,
                &headers,
                body,
            );
        }

        // Create credentials
        let credentials = Credentials {
            access_key_id: self.config.access_key.clone(),
            secret_access_key: self.config.secret_key.clone(),
            session_token: self.config.session_token.clone(),
        };

        // Create signing config
        let signing_config = SigningConfig {
            region: self.config.region.clone(),
            service: "s3".to_string(),
        };

        // Create signing request
        let signing_request = SigningRequest {
            method: method.to_string(),
            uri: path.clone(),
            query_params: query.to_vec(),
            headers: sign_headers.clone(),
            payload: payload.to_vec(),
        };

        // Sign the request using imported signer
        let signed = signer::sign_request(&credentials, &signing_config, &signing_request, timestamp)
            .map_err(|e| S3Error::AccessDenied(format!("Signing failed: {:?}", e)))?;

        // Build final headers with auth
        let mut headers: Vec<(String, String)> = sign_headers;
        headers.push(("x-amz-date".to_string(), signed.x_amz_date));
        headers.push(("x-amz-content-sha256".to_string(), signed.x_amz_content_sha256));
        headers.push(("authorization".to_string(), signed.authorization));

        if let Some(token) = signed.x_amz_security_token {
            headers.push(("x-amz-security-token".to_string(), token));
        }

        // Make HTTP request
        self.make_http_request(
            method,
            &scheme,
            &authority,
            &path_and_query,
            &headers,
            body,
        )
    }

    /// Build endpoint URL parts
    fn build_endpoint(
        &self,
        bucket: &str,
        path: &str,
        query: &[(String, String)],
    ) -> Result<(String, Scheme, String, String), S3Error> {
        let base_endpoint = self.config.get_endpoint();

        // Parse the base URL
        let (scheme, rest) = if base_endpoint.starts_with("https://") {
            (Scheme::Https, &base_endpoint[8..])
        } else if base_endpoint.starts_with("http://") {
            (Scheme::Http, &base_endpoint[7..])
        } else {
            return Err(S3Error::InvalidRequest("Invalid endpoint URL".to_string()));
        };

        let (host, authority, full_path) = if bucket.is_empty() {
            // List buckets - use the base endpoint
            let host = rest.split('/').next().unwrap_or(rest).to_string();
            let authority = host.clone();
            (host, authority, "/".to_string())
        } else if self.config.path_style || self.config.mode == crate::config::Mode::Standard {
            // Path-style: https://endpoint/bucket/key
            let host = rest.split('/').next().unwrap_or(rest).to_string();
            let authority = host.clone();
            let full_path = format!("/{}{}", bucket, path);
            (host, authority, full_path)
        } else {
            // Virtual-hosted style: https://bucket.s3.region.amazonaws.com/key
            let host = format!("{}.{}", bucket, rest);
            let authority = host.clone();
            (host, authority, path.to_string())
        };

        // Build path with query string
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

    /// Get current timestamp as Unix epoch seconds
    fn get_timestamp(&self) -> u64 {
        let now = wall_clock::now();
        now.seconds
    }

    /// Make an HTTP request using WASI HTTP
    fn make_http_request(
        &self,
        method: &str,
        scheme: &Scheme,
        authority: &str,
        path_and_query: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
    ) -> Result<(u16, Vec<(String, String)>, Vec<u8>), S3Error> {
        // Create headers
        let header_entries: Vec<(String, Vec<u8>)> = headers
            .iter()
            .map(|(k, v)| (k.clone(), v.as_bytes().to_vec()))
            .collect();

        let fields = Fields::from_list(&header_entries)
            .map_err(|e| S3Error::NetworkError(format!("Failed to create headers: {:?}", e)))?;

        // Create request
        let request = OutgoingRequest::new(fields);

        // Set method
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
            .map_err(|_| S3Error::NetworkError("Failed to set method".to_string()))?;

        request
            .set_scheme(Some(scheme))
            .map_err(|_| S3Error::NetworkError("Failed to set scheme".to_string()))?;

        request
            .set_authority(Some(authority))
            .map_err(|_| S3Error::NetworkError("Failed to set authority".to_string()))?;

        request
            .set_path_with_query(Some(path_and_query))
            .map_err(|_| S3Error::NetworkError("Failed to set path".to_string()))?;

        // Write body if present
        if let Some(data) = body {
            let outgoing_body = request
                .body()
                .map_err(|_| S3Error::NetworkError("Failed to get body".to_string()))?;

            let stream = outgoing_body
                .write()
                .map_err(|_| S3Error::NetworkError("Failed to get body stream".to_string()))?;

            // Write in chunks
            let mut offset = 0;
            while offset < data.len() {
                let chunk_size = core::cmp::min(4096, data.len() - offset);
                let chunk = &data[offset..offset + chunk_size];

                stream
                    .blocking_write_and_flush(chunk)
                    .map_err(|e| S3Error::NetworkError(format!("Failed to write body: {:?}", e)))?;

                offset += chunk_size;
            }

            drop(stream);
            OutgoingBody::finish(outgoing_body, None)
                .map_err(|e| S3Error::NetworkError(format!("Failed to finish body: {:?}", e)))?;
        }

        // Send request
        let future_response = outgoing_handler::handle(request, None)
            .map_err(|e| S3Error::NetworkError(format!("Failed to send request: {:?}", e)))?;

        // Wait for response
        let response = loop {
            if let Some(result) = future_response.get() {
                break result
                    .map_err(|_| S3Error::NetworkError("Response future error".to_string()))?
                    .map_err(|e| S3Error::NetworkError(format!("HTTP error: {:?}", e)))?;
            }
            // Poll the future
            future_response.subscribe().block();
        };

        // Get status and headers
        let status = response.status();

        let response_headers: Vec<(String, String)> = response
            .headers()
            .entries()
            .iter()
            .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v).to_string()))
            .collect();

        // Read response body
        let incoming_body = response
            .consume()
            .map_err(|_| S3Error::NetworkError("Failed to get response body".to_string()))?;

        let stream = incoming_body
            .stream()
            .map_err(|_| S3Error::NetworkError("Failed to get response stream".to_string()))?;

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
                Err(e) => {
                    return Err(S3Error::NetworkError(format!(
                        "Failed to read response: {:?}",
                        e
                    )))
                }
            }
        }

        Ok((status, response_headers, body_data))
    }
}
