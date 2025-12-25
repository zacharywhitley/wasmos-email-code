#[allow(warnings)]
mod bindings;

mod signer;

use bindings::exports::aws::sigv4::signer::Guest as SignerGuest;
use bindings::exports::aws::sigv4::types::{
    Credentials, Error, PresignOptions, PresignedUrl, SignedHeaders, SigningConfig, SigningRequest,
};

struct Component;

impl SignerGuest for Component {
    fn sign_request(
        credentials: Credentials,
        config: SigningConfig,
        request: SigningRequest,
        timestamp: u64,
    ) -> Result<SignedHeaders, Error> {
        signer::sign_request(credentials, config, request, timestamp)
    }

    fn presign_url(
        credentials: Credentials,
        config: SigningConfig,
        method: String,
        host: String,
        uri: String,
        query_params: Vec<(String, String)>,
        options: PresignOptions,
        timestamp: u64,
    ) -> Result<PresignedUrl, Error> {
        signer::presign_url(
            credentials,
            config,
            method,
            host,
            uri,
            query_params,
            options,
            timestamp,
        )
    }

    fn hash_payload(payload: Vec<u8>) -> String {
        signer::hash_payload(&payload)
    }
}

bindings::export!(Component with_types_in bindings);
