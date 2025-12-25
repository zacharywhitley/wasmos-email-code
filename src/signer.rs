use hmac::{Hmac, Mac};
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use sha2::{Digest, Sha256};

use crate::bindings::exports::aws::sigv4::types::{
    Credentials, Error, PresignOptions, PresignedUrl, SignedHeaders, SigningConfig, SigningRequest,
};

/// Characters that should NOT be encoded in URI paths
const URI_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'.')
    .remove(b'_')
    .remove(b'~');

type HmacSha256 = Hmac<Sha256>;

/// Sign an HTTP request using AWS Signature Version 4
pub fn sign_request(
    credentials: Credentials,
    config: SigningConfig,
    request: SigningRequest,
    timestamp: u64,
) -> Result<SignedHeaders, Error> {
    // Format timestamp
    let (amz_date, date_stamp) = format_timestamp(timestamp);

    // Calculate payload hash
    let payload_hash = hash_payload(&request.payload);

    // Build headers list with required headers
    let mut headers = request.headers.clone();

    // Ensure host is in headers
    let has_host = headers.iter().any(|(k, _)| k.to_lowercase() == "host");
    if !has_host {
        return Err(Error::InvalidRequest(
            "Request headers must include 'host'".to_string(),
        ));
    }

    // Create canonical request
    let canonical_request = create_canonical_request(
        &request.method,
        &request.uri,
        &request.query_params,
        &headers,
        &payload_hash,
    );

    // Create string to sign
    let credential_scope = format!(
        "{}/{}/{}/aws4_request",
        date_stamp, config.region, config.service
    );

    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        credential_scope,
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );

    // Calculate signature
    let signing_key = derive_signing_key(
        &credentials.secret_access_key,
        &date_stamp,
        &config.region,
        &config.service,
    );
    let signature = hmac_sha256(&signing_key, string_to_sign.as_bytes());

    // Get signed headers list
    let signed_headers = get_signed_headers_list(&headers);

    // Create authorization header
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{}, SignedHeaders={}, Signature={}",
        credentials.access_key_id,
        credential_scope,
        signed_headers,
        hex::encode(signature)
    );

    Ok(SignedHeaders {
        authorization,
        x_amz_date: amz_date,
        x_amz_content_sha256: payload_hash,
        x_amz_security_token: credentials.session_token,
    })
}

/// Generate a presigned URL
pub fn presign_url(
    credentials: Credentials,
    config: SigningConfig,
    method: String,
    host: String,
    uri: String,
    query_params: Vec<(String, String)>,
    options: PresignOptions,
    timestamp: u64,
) -> Result<PresignedUrl, Error> {
    // Validate expiration
    if options.expires_in > 604800 {
        return Err(Error::InvalidConfig(
            "Expiration cannot exceed 7 days (604800 seconds)".to_string(),
        ));
    }

    // Format timestamp
    let (amz_date, date_stamp) = format_timestamp(timestamp);

    let credential_scope = format!(
        "{}/{}/{}/aws4_request",
        date_stamp, config.region, config.service
    );

    let credential = format!("{}/{}", credentials.access_key_id, credential_scope);

    // Build query parameters for presigned URL
    let mut presign_params = query_params.clone();
    presign_params.push(("X-Amz-Algorithm".to_string(), "AWS4-HMAC-SHA256".to_string()));
    presign_params.push(("X-Amz-Credential".to_string(), credential.clone()));
    presign_params.push(("X-Amz-Date".to_string(), amz_date.clone()));
    presign_params.push((
        "X-Amz-Expires".to_string(),
        options.expires_in.to_string(),
    ));
    presign_params.push(("X-Amz-SignedHeaders".to_string(), "host".to_string()));

    if let Some(ref token) = credentials.session_token {
        presign_params.push(("X-Amz-Security-Token".to_string(), token.clone()));
    }

    // Sort parameters
    presign_params.sort_by(|a, b| a.0.cmp(&b.0));

    // Create canonical query string
    let canonical_query = create_canonical_query_string(&presign_params);

    // Create canonical request with UNSIGNED-PAYLOAD
    let headers = vec![("host".to_string(), host.clone())];
    let canonical_request = format!(
        "{}\n{}\n{}\nhost:{}\n\nhost\nUNSIGNED-PAYLOAD",
        method,
        encode_uri_path(&uri),
        canonical_query,
        host
    );

    // Create string to sign
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{}\n{}\n{}",
        amz_date,
        credential_scope,
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );

    // Calculate signature
    let signing_key = derive_signing_key(
        &credentials.secret_access_key,
        &date_stamp,
        &config.region,
        &config.service,
    );
    let signature = hex::encode(hmac_sha256(&signing_key, string_to_sign.as_bytes()));

    // Build final URL
    let scheme = "https"; // Presigned URLs should use HTTPS
    let url = format!(
        "{}://{}{}{}&X-Amz-Signature={}",
        scheme,
        host,
        uri,
        if canonical_query.is_empty() {
            "?".to_string()
        } else {
            format!("?{}&", canonical_query)
        },
        signature
    );

    Ok(PresignedUrl {
        url,
        expires_at: timestamp + options.expires_in,
    })
}

/// Compute SHA256 hash of payload as hex string
pub fn hash_payload(payload: &[u8]) -> String {
    hex::encode(Sha256::digest(payload))
}

/// Create canonical request string
fn create_canonical_request(
    method: &str,
    uri: &str,
    query_params: &[(String, String)],
    headers: &[(String, String)],
    payload_hash: &str,
) -> String {
    let canonical_uri = encode_uri_path(uri);
    let canonical_query = create_canonical_query_string(query_params);
    let (canonical_headers, signed_headers) = create_canonical_headers(headers);

    format!(
        "{}\n{}\n{}\n{}\n{}\n{}",
        method, canonical_uri, canonical_query, canonical_headers, signed_headers, payload_hash
    )
}

/// Encode URI path for canonical request
fn encode_uri_path(uri: &str) -> String {
    if uri.is_empty() || uri == "/" {
        return "/".to_string();
    }

    let segments: Vec<String> = uri
        .split('/')
        .map(|s| utf8_percent_encode(s, URI_ENCODE_SET).to_string())
        .collect();

    segments.join("/")
}

/// Create canonical query string
fn create_canonical_query_string(query: &[(String, String)]) -> String {
    if query.is_empty() {
        return String::new();
    }

    let mut sorted: Vec<_> = query
        .iter()
        .map(|(k, v)| {
            (
                utf8_percent_encode(k, URI_ENCODE_SET).to_string(),
                utf8_percent_encode(v, URI_ENCODE_SET).to_string(),
            )
        })
        .collect();

    sorted.sort_by(|a, b| {
        let key_cmp = a.0.cmp(&b.0);
        if key_cmp == core::cmp::Ordering::Equal {
            a.1.cmp(&b.1)
        } else {
            key_cmp
        }
    });

    sorted
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("&")
}

/// Create canonical headers and signed headers list
fn create_canonical_headers(headers: &[(String, String)]) -> (String, String) {
    let mut sorted: Vec<_> = headers
        .iter()
        .map(|(k, v)| (k.to_lowercase(), v.trim().to_string()))
        .collect();

    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    let canonical = sorted
        .iter()
        .map(|(k, v)| format!("{}:{}\n", k, v))
        .collect::<String>();

    let signed = sorted
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");

    (canonical, signed)
}

/// Get signed headers list
fn get_signed_headers_list(headers: &[(String, String)]) -> String {
    let mut keys: Vec<_> = headers.iter().map(|(k, _)| k.to_lowercase()).collect();
    keys.sort();
    keys.join(";")
}

/// Derive signing key
fn derive_signing_key(secret_key: &str, date_stamp: &str, region: &str, service: &str) -> Vec<u8> {
    let k_date = hmac_sha256(format!("AWS4{}", secret_key).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    hmac_sha256(&k_service, b"aws4_request")
}

/// Calculate HMAC-SHA256
fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC can take key of any size");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

/// Format Unix timestamp to AWS date format
fn format_timestamp(timestamp: u64) -> (String, String) {
    let days_since_epoch = timestamp / 86400;
    let time_of_day = timestamp % 86400;

    let hours = time_of_day / 3600;
    let minutes = (time_of_day % 3600) / 60;
    let seconds = time_of_day % 60;

    let (year, month, day) = days_to_ymd(days_since_epoch as i64);

    let amz_date = format!(
        "{:04}{:02}{:02}T{:02}{:02}{:02}Z",
        year, month, day, hours, minutes, seconds
    );
    let date_stamp = format!("{:04}{:02}{:02}", year, month, day);

    (amz_date, date_stamp)
}

/// Convert days since Unix epoch to year/month/day
fn days_to_ymd(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    (year as i32, m, d)
}
