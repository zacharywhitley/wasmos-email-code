//! Wire-format roundtrip tests for the tpm2-commands codec.

use tpm2_commands::{
    create_primary_ecdsa_p256_owner, parse_create_primary, parse_sign_ecdsa, parse_startup,
    sign_ecdsa_p256, startup_clear, EcdsaSignature, TpmError, TpmHandle, TpmRc,
};

#[test]
fn startup_command_bytes_are_well_formed() {
    let cmd = startup_clear();
    assert_eq!(cmd.len(), 12);
    // tag = TPM_ST_NO_SESSIONS (0x8001)
    assert_eq!(&cmd[0..2], &[0x80, 0x01]);
    // size = 12
    assert_eq!(&cmd[2..6], &[0x00, 0x00, 0x00, 0x0C]);
    // commandCode = TPM_CC_STARTUP (0x0144)
    assert_eq!(&cmd[6..10], &[0x00, 0x00, 0x01, 0x44]);
    // startupType = TPM_SU_CLEAR
    assert_eq!(&cmd[10..12], &[0x00, 0x00]);
}

#[test]
fn create_primary_bytes_carry_correct_command_code() {
    let cmd = create_primary_ecdsa_p256_owner();
    // tag = TPM_ST_SESSIONS
    assert_eq!(&cmd[0..2], &[0x80, 0x02]);
    // commandCode = TPM_CC_CreatePrimary (0x0131)
    assert_eq!(&cmd[6..10], &[0x00, 0x00, 0x01, 0x31]);
    // authHandle = TPM_RH_OWNER
    assert_eq!(&cmd[10..14], &[0x40, 0x00, 0x00, 0x01]);
    // Size field matches actual length.
    let claimed = u32::from_be_bytes([cmd[2], cmd[3], cmd[4], cmd[5]]);
    assert_eq!(claimed as usize, cmd.len());
}

#[test]
fn sign_bytes_carry_correct_command_code() {
    let digest = [0x42u8; 32];
    let cmd = sign_ecdsa_p256(TpmHandle(0x8000_0000), &digest);
    assert_eq!(&cmd[0..2], &[0x80, 0x02]);
    assert_eq!(&cmd[6..10], &[0x00, 0x00, 0x01, 0x6D]);
    // keyHandle
    assert_eq!(&cmd[10..14], &[0x80, 0x00, 0x00, 0x00]);
    // Size field matches actual length.
    let claimed = u32::from_be_bytes([cmd[2], cmd[3], cmd[4], cmd[5]]);
    assert_eq!(claimed as usize, cmd.len());
    // digest should appear somewhere with its length prefix (0x0020)
    assert!(cmd.windows(2).any(|w| w == [0x00, 0x20]));
}

#[test]
fn startup_response_rc_success_parses_ok() {
    // header: tag=NO_SESSIONS, size=10, rc=0
    let resp = [
        0x80, 0x01, // tag
        0x00, 0x00, 0x00, 0x0A, // size
        0x00, 0x00, 0x00, 0x00, // rc
    ];
    parse_startup(&resp).expect("startup success parses");
}

#[test]
fn startup_response_rc_failure_surfaces_rc() {
    let resp = [
        0x80, 0x01, 0x00, 0x00, 0x00, 0x0A, 0x00, 0x00, 0x01, 0x00, // RC = 0x100
    ];
    let err = parse_startup(&resp).unwrap_err();
    match err {
        TpmError::Rc(TpmRc(0x100)) => {}
        other => panic!("unexpected: {other:?}"),
    }
}

#[test]
fn create_primary_response_parses_ecdsa_p256_shape() {
    // Build a canned response body:
    //   objectHandle = 0x80000001
    //   parameterSize = 0 (contents unused for the trailer we omit)
    //   TPM2B_PUBLIC { TPMT_PUBLIC { ... unique: (X=32B, Y=32B) } }
    //   remaining fields omitted (parser only reads through unique)
    let mut tpmt_public = Vec::new();
    tpmt_public.extend_from_slice(&0x0023u16.to_be_bytes()); // type ECC
    tpmt_public.extend_from_slice(&0x000Bu16.to_be_bytes()); // nameAlg SHA256
    tpmt_public.extend_from_slice(&0x00040472u32.to_be_bytes()); // attrs
    tpmt_public.extend_from_slice(&0x0000u16.to_be_bytes()); // authPolicy len
    tpmt_public.extend_from_slice(&0x0010u16.to_be_bytes()); // symmetric NULL
    tpmt_public.extend_from_slice(&0x0018u16.to_be_bytes()); // scheme ECDSA
    tpmt_public.extend_from_slice(&0x000Bu16.to_be_bytes()); // scheme hashAlg
    tpmt_public.extend_from_slice(&0x0003u16.to_be_bytes()); // curveID P-256
    tpmt_public.extend_from_slice(&0x0010u16.to_be_bytes()); // kdf NULL
    tpmt_public.extend_from_slice(&0x0020u16.to_be_bytes()); // X.size = 32
    let x: Vec<u8> = (1u8..=32).collect();
    tpmt_public.extend_from_slice(&x);
    tpmt_public.extend_from_slice(&0x0020u16.to_be_bytes()); // Y.size = 32
    let y: Vec<u8> = (33u8..=64).collect();
    tpmt_public.extend_from_slice(&y);

    let mut body = Vec::new();
    body.extend_from_slice(&0x80000001u32.to_be_bytes()); // objectHandle
    body.extend_from_slice(&0u32.to_be_bytes()); // parameterSize
    body.extend_from_slice(&(tpmt_public.len() as u16).to_be_bytes());
    body.extend_from_slice(&tpmt_public);

    let mut resp = Vec::new();
    resp.extend_from_slice(&0x8002u16.to_be_bytes()); // tag SESSIONS
    let size = (10 + body.len()) as u32;
    resp.extend_from_slice(&size.to_be_bytes());
    resp.extend_from_slice(&0u32.to_be_bytes()); // rc success
    resp.extend_from_slice(&body);

    let parsed = parse_create_primary(&resp).expect("parse success");
    assert_eq!(parsed.handle, TpmHandle(0x80000001));
    assert_eq!(parsed.public_x, x);
    assert_eq!(parsed.public_y, y);
}

#[test]
fn sign_response_parses_ecdsa_pair() {
    let r: Vec<u8> = (1u8..=32).collect();
    let s: Vec<u8> = (33u8..=64).collect();

    let mut body = Vec::new();
    body.extend_from_slice(&0u32.to_be_bytes()); // parameterSize
    body.extend_from_slice(&0x0018u16.to_be_bytes()); // sigAlg = ECDSA
    body.extend_from_slice(&0x000Bu16.to_be_bytes()); // hashAlg = SHA256
    body.extend_from_slice(&(r.len() as u16).to_be_bytes());
    body.extend_from_slice(&r);
    body.extend_from_slice(&(s.len() as u16).to_be_bytes());
    body.extend_from_slice(&s);

    let mut resp = Vec::new();
    resp.extend_from_slice(&0x8002u16.to_be_bytes()); // tag SESSIONS
    let size = (10 + body.len()) as u32;
    resp.extend_from_slice(&size.to_be_bytes());
    resp.extend_from_slice(&0u32.to_be_bytes()); // rc success
    resp.extend_from_slice(&body);

    let sig = parse_sign_ecdsa(&resp).expect("parse ecdsa");
    assert_eq!(sig, EcdsaSignature { r, s });
}
