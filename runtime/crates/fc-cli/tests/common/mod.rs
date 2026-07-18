//! Shared test fixtures for the `fc-cli` integration test binaries.
//!
//! Rust's `#[path]` attribute lets several integration test binaries
//! consume the same source file for a common module; each `tests/*.rs`
//! entry point that needs it declares
//!
//! ```ignore
//! #[path = "common/mod.rs"]
//! mod common;
//! use common::*;
//! ```
//!
//! Right now the only fixture worth centralising is the deterministic
//! RSA-3072 PKCS#8 DER key used by every PS256 round-trip test. Fresh
//! 3072-bit RSA keygen takes ~1 s in release mode and >2 min in debug
//! mode, so we compile the key material in and let each test binary
//! reuse it. The same key is byte-identical to the fixture the wave-12
//! `fc-signer-software` PS256 tests use so anyone cross-referencing the
//! PS256 suites across crates sees the exact same key.
//!
//! Regenerate with the six-line program below (identical seed as the
//! matching `fc-signer-software` fixture):
//!
//! ```ignore
//! use rand_chacha::rand_core::SeedableRng;
//! use rsa::pkcs8::EncodePrivateKey;
//! let mut rng = rand_chacha::ChaCha20Rng::from_seed([0xC3u8; 32]);
//! let key = rsa::RsaPrivateKey::new(&mut rng, 3072).unwrap();
//! let der = key.to_pkcs8_der().unwrap();
//! println!("{}", hex::encode(der.as_bytes()));
//! ```

#![allow(dead_code)]

use std::sync::OnceLock;

use fc_manifest::Principal;
use fc_signer_software::RsaPssSigner;

/// Deterministic RSA-3072 PKCS#8 DER hex fixture.
///
/// The bytes are the wire-canonical PKCS#8 encoding of a keypair
/// generated with a fixed ChaCha20 seed of `[0xC3; 32]`. Compiled in
/// rather than regenerated per test so the PS256 CLI suites do not pay
/// the RSA keygen cost on every `cargo test` run.
pub const TEST_PS256_PKCS8_DER_HEX: &str = concat!(
    "308206fd020100300d06092a864886f70d0101010500048206e7308206e30201000282018100",
    "deb432249e80ca9dd61eefcfd43f79c7842227f13cf6f7d5c4e4d1cc58e8a4fcb958a975f20a",
    "e377ec32caac2b1d4454f5b9bc13f48bc0b0e5f6510957ebe6500c7064225826f30129afb241",
    "dee089ca51ed61e4a54b5c85d3021cc1208073098f9f79acbcb521f695ff4c230ec8c0b9b3f9",
    "a20554c8cae7c4709304405f47a9d94391784ce3a4f3f27397bf4468be360a7cec456d893367",
    "ba0424e02ba246695dc5d443896dc5abdb0eee6045897697933faf4857bac05371c14dfca0b2",
    "d69e8e30729fff239880f4f7c3b99878fa5b8c960dedc3fcc1c6fc5592d87e8e264ff3ac2d7f",
    "3a4646dac865c08420aa07085b19af79d5e1fec9075d2f63ba45303d28959b1aea7c9382e057",
    "63227fb26ccaca4ee83974aee62eb8834a1a993527e8545320260e1ca4a0b56521f7027d1c59",
    "3a7ad5731920a04b470086ee91da0019b922a19ab2930a17b0d48c9316487a6cf5ed7398eae5",
    "6dd4f24816bdc64f5aac0a778b8bf5e47c94bc77f7c32567247e39a18221dee806cd849f430a",
    "654ecc7302030100010282018017d14bbf90d8135358100cf3bc2e61b6cdd1dd55b6806f3704",
    "8cb8475386e60645484f2f570885155144895a6a6e01ddd83dd9f88461e1e4c963537d5d52d4",
    "59e14aafdae074a1ee90e7c277baff669d25afee95467c4dd3de224eb2f4e7e7e5b0df8c62c5",
    "f7d53f0b01b7c1d415f24eaa09dba3185335281e612fc7f79e790a983adab6f3fa30ad0a5404",
    "79a7365089750bb13527a6d1c1992a524b4b3f5aaa7025f53297e30e8df7aa9c21ddadfae9f1",
    "0c91917a1875f336aa46cdeaddd58802646a03c25ae3c7b733bd0cc79b01d0c498dd17a66637",
    "7b7868fd889150bd7fb28ffc665533803e5a0396466bf2398ea68e3e33578b16019fc07fa1a3",
    "b37ada80559b431cc927a514ad015afab61f7c4758ecca22c936132669c5cb28c3b81d6ec0ff",
    "38c750f76da14df5252605237a9f114dbdb89f78313532c75b44c30336d7494dde1b564ab3bf",
    "47d1e8477d87f26337ce866d4f7e2c70fc96360568975da7aad129b3cf863af37f64a2241684",
    "0f65ec1dd185bbbad6fa3eacc3ade5e7f90281c100e1f3b74294394fb139a1b4cf1de240813b",
    "85dfdc43a3878b462a06d96e7ad9532be589046b2840994f13b037a4a175dd52e585737a1c45",
    "1298e5e5a4e02395f96790c443d3c82d02c1543d1bdc38d354d8c1e918f3d30b8ab7c7d6e51e",
    "2ce8961d7e25c4c1479b456f56241ee2ef908d2a5324bd4cca530cb19368bd2af58f68f40c9a",
    "5d7520b7e0d4fef7007e62ef5b950836728a83e222a30853392831d956492417547d8bae7df6",
    "ebb2a244e1173a8909d23021c6ac96e16ea0759b1f67950281c100fc51e6b68f73d4a43b567c",
    "c33a46e796f3517f3e55e01ddd7b7eb71328223efb894b4cfdf24be20763fe1556bd637e9e43",
    "3b2f8e21193346d251c370a41b723c0a5b2949432e85c1be703ef90333af36f1e8984ef10344",
    "e08ae838b2feabbc3ab27cf478a7f85419af7bb5603517846d8de959992fad3c99e16f249e9b",
    "1356a766bcf0818886bca529cb184a42a7cd08b7577f2d77de83c5ead7a0112d7cea557636e5",
    "e5fc27c9a6f195782b8d680f501bd899c981549ca0274fca45371dc1e70281c011d0743f648e",
    "4c312dd908f75764d22f1e3144e009d927c39c498df6b09630f234c0c917b7171a58bbfa5267",
    "60ac762d77eeaea1d71bc97a58e1af445b8392bc7224e0c4743b11096992a9aabba7234a4a38",
    "a797170a299bcb378f42cb2941412c9c188035b8de8e0fe41bbeefa7719f1f9a248864388369",
    "b9ca64749da174a812adb7b1ec9d22c23028d5f28d0461d8b79c4926a8b3132e25ea6f1d4f84",
    "f69cadf1918150d0a5763af48445f4e6463d90365d02fc76bc7ebcd14b075aae942d0281c100",
    "b310b4b92ec937496e4b0cb3c831f5bd2ce4d376bb9f17d2cd07ba893fdc3df269172586bb63",
    "9aff3fb95c0f78cc99595bc12f18a0e8af793d5d8563f532fd391ae8633e790d1523d030fc9f",
    "dfe3d81f1842c7848e8a9161017398797f3f05906a873f40398484bacdccef855d6859351e97",
    "525ce2770120fbd9d29534dcde8c62df079805fa08faf5d40a62f936f8cd8cbfeda3a9042364",
    "5c2bb68f3a47024eb05c797f641a2083f7c2e9cb8ec920c4eb5e2695d8d0e16ecf37530717fc",
    "68550281c072bce850e304a1e96e1a3fb34c6b6effa701119a2bf7fc192b88a7819b742629fc",
    "a8a926f5cbbdc4c1df6db5b1bb4548e3718ec258ac1e599005531473f980b2183fe82083b822",
    "58c335c71b7af316bbe8b349e8fd8db41fcab6263674f6acd94a8befcb694aa545c51890dafb",
    "9d4bb3a2c6da28ffae2bbb2cd7d27aef165a7f2e063860beaba9529b70a5a645a6533ad5d2fd",
    "08dcfce7b148238e34920f3fdcc1223b85fe19ff4db9a47cb87e4208c592affca172011b6deb",
    "308fdc3ddfe162",
);

/// Hex-decoded PKCS#8 DER bytes, cached per test binary. Cheap even in
/// debug mode (~3.6 kB hex → bytes decode is milliseconds); worth
/// caching so multiple helper calls within one test binary do not
/// repeat the decode.
pub fn test_ps256_pkcs8_der() -> &'static [u8] {
    static DER: OnceLock<Vec<u8>> = OnceLock::new();
    DER.get_or_init(|| hex::decode(TEST_PS256_PKCS8_DER_HEX).expect("hex fixture"))
        .as_slice()
}

/// The [`rsa::RsaPrivateKey`] decoded from the PKCS#8 fixture, cached
/// per test binary so downstream helpers (public-key extraction, PKCS#1
/// re-encoding for the `fc-signer-software` constructor) do not pay the
/// PKCS#8 parse cost more than once.
pub fn cached_rsa3072_key() -> &'static rsa::RsaPrivateKey {
    use rsa::pkcs8::DecodePrivateKey;
    static KEY: OnceLock<rsa::RsaPrivateKey> = OnceLock::new();
    KEY.get_or_init(|| {
        rsa::RsaPrivateKey::from_pkcs8_der(test_ps256_pkcs8_der())
            .expect("PKCS#8 fixture parses")
    })
}

/// Build a fresh [`RsaPssSigner`] over the deterministic RSA-3072 key,
/// bound to `principal`. Routes through PKCS#1 DER so the width-
/// inference path used by production callers is the one that stamps the
/// signer's width.
pub fn deterministic_rsa3072_signer(principal: Principal) -> RsaPssSigner {
    use rsa::pkcs1::EncodeRsaPrivateKey;
    let pkcs1_der = cached_rsa3072_key()
        .to_pkcs1_der()
        .expect("PKCS#1 DER re-encode");
    RsaPssSigner::from_pkcs1_der(pkcs1_der.as_bytes(), principal, Vec::new())
        .expect("RsaPssSigner from deterministic RSA-3072 key")
}

/// Hex-encoded big-endian modulus of the deterministic RSA-3072 public
/// key, formatted the way `fc-trust-store`'s wave-12 PS256 schema
/// spells it. Cached per test binary so the tests can splice it into
/// TOML rows without recomputing the encoding for every call.
pub fn rsa3072_public_modulus_hex() -> &'static str {
    static M: OnceLock<String> = OnceLock::new();
    M.get_or_init(|| {
        use rsa::traits::PublicKeyParts;
        hex::encode(cached_rsa3072_key().n().to_bytes_be())
    })
}

/// Hex-encoded big-endian public exponent of the deterministic RSA-3072
/// key, formatted the way `fc-trust-store`'s wave-12 PS256 schema
/// spells it.
pub fn rsa3072_public_exponent_hex() -> &'static str {
    static E: OnceLock<String> = OnceLock::new();
    E.get_or_init(|| {
        use rsa::traits::PublicKeyParts;
        hex::encode(cached_rsa3072_key().e().to_bytes_be())
    })
}
