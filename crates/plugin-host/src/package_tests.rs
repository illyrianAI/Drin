use super::*;

fn module() -> Vec<u8> {
    wat::parse_str(r#"(module (memory (export "memory") 1) (@custom "name-ish" "x"))"#).unwrap()
}

#[test]
fn build_then_parse_round_trips_and_keeps_other_sections() {
    let pkg = build(&module(), br#"{"id":"a.b"}"#).unwrap();
    let parsed = parse(&pkg).unwrap();
    assert_eq!(parsed.manifest, br#"{"id":"a.b"}"#);
    assert!(parsed.signature.is_none());
    assert!(walk(&pkg).unwrap().iter().any(|s| s.name == Some("name-ish")));
    // Rebuilding replaces the manifest instead of adding a second one.
    let again = build(&pkg, b"{}").unwrap();
    assert_eq!(parse(&again).unwrap().manifest, b"{}");
    assert_eq!(unsigned_part(&again).unwrap(), &again[..]);
}

#[test]
fn signatures_must_be_last_exact_size_and_cover_the_prefix() {
    let pkg = build(&module(), b"{}").unwrap();
    let signed = append_signature(&pkg, &[7; 32], &[9; 64]);
    let sig = parse(&signed).unwrap().signature.unwrap();
    assert_eq!((sig.public_key, sig.signature, sig.signed), (&[7u8; 32][..], &[9u8; 64][..], &pkg[..]));
    assert_eq!(unsigned_part(&signed).unwrap(), &pkg[..]);
    let mut not_last = signed.clone();
    not_last.extend_from_slice(&custom_section("later", b""));
    assert_eq!(parse(&not_last), Err(PackageError::SignatureNotLast));
    let mut short = pkg.clone();
    short.extend_from_slice(&custom_section(SIGNATURE_SECTION, &[0; 95]));
    assert_eq!(parse(&short), Err(PackageError::BadSignatureSection));
    let rebuilt = build(&signed, b"{}").unwrap();
    assert!(parse(&rebuilt).unwrap().signature.is_none(), "repacking drops a stale signature");
}

#[test]
fn hostile_layouts_are_refused() {
    let base = module();
    assert_eq!(parse(&base), Err(PackageError::MissingManifest));
    assert_eq!(walk(b"\0asm\x02\0\0\0"), Err(PackageError::NotWasm));
    assert_eq!(walk(b"MZ"), Err(PackageError::NotWasm));
    let mut two = build(&base, b"{}").unwrap();
    two.extend_from_slice(&custom_section(MANIFEST_SECTION, b"{}"));
    assert_eq!(parse(&two), Err(PackageError::DuplicateManifest));
    let mut reserved = build(&base, b"{}").unwrap();
    reserved.extend_from_slice(&custom_section("drin.asset.x", b""));
    assert!(matches!(parse(&reserved), Err(PackageError::Reserved(_))));
    let mut big = MAGIC.to_vec();
    big.extend_from_slice(&custom_section(MANIFEST_SECTION, &vec![b' '; MAX_MANIFEST_BYTES + 1]));
    assert_eq!(parse(&big), Err(PackageError::ManifestTooLarge));
    assert_eq!(build(&base, &vec![b' '; MAX_MANIFEST_BYTES + 1]), Err(PackageError::ManifestTooLarge));
    assert_eq!(walk(&vec![0u8; MAX_PACKAGE_BYTES + 1]), Err(PackageError::TooLarge(MAX_PACKAGE_BYTES + 1)));
}

#[test]
fn truncated_and_overflowing_sizes_are_malformed_not_panics() {
    let mut cases: Vec<Vec<u8>> = Vec::new();
    for tail in [
        &[1u8][..],                               // id without size
        &[1, 0x80],                               // unterminated LEB
        &[1, 0xFF, 0xFF, 0xFF, 0xFF, 0x7F],       // > u32
        &[1, 0x80, 0x80, 0x80, 0x80, 0x80, 0x01], // six-byte LEB
        &[1, 5, 0, 0],                            // size past the end
        &[0, 3, 10, b'a', b'b'],                  // custom name longer than the section
    ] {
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(tail);
        cases.push(bytes);
    }
    for bytes in cases {
        assert_eq!(walk(&bytes), Err(PackageError::Malformed), "{bytes:?}");
    }
    let mut bad_name = MAGIC.to_vec();
    bad_name.extend_from_slice(&[0, 3, 2, 0xFF, 0xFE]);
    assert_eq!(walk(&bad_name), Err(PackageError::BadName));
}

#[test]
fn section_count_is_capped() {
    let mut bytes = MAGIC.to_vec();
    for _ in 0..=MAX_SECTIONS {
        bytes.extend_from_slice(&custom_section("c", b""));
    }
    assert_eq!(walk(&bytes), Err(PackageError::TooManySections));
}

#[test]
fn leb_encoding_round_trips_at_boundaries() {
    for v in [0usize, 1, 127, 128, 16_383, 16_384, u32::MAX as usize] {
        let mut out = Vec::new();
        leb_encode(v, &mut out);
        let mut pos = 0;
        assert_eq!(leb_u32(&out, &mut pos).unwrap() as usize, v);
        assert_eq!(pos, out.len());
    }
}

#[test]
fn data_only_modules_are_recognised() {
    let data = build(&EMPTY_MODULE, b"{}").unwrap();
    assert!(is_data_only(&data).unwrap());
    assert!(!is_data_only(&build(&module(), b"{}").unwrap()).unwrap(), "a memory section is not data-only");
    assert!(is_data_only(b"MZ").is_err());
}

#[test]
fn every_error_has_a_message() {
    for e in [
        PackageError::TooLarge(1),
        PackageError::NotWasm,
        PackageError::Malformed,
        PackageError::TooManySections,
        PackageError::BadName,
        PackageError::MissingManifest,
        PackageError::DuplicateManifest,
        PackageError::ManifestTooLarge,
        PackageError::SignatureNotLast,
        PackageError::BadSignatureSection,
        PackageError::Reserved("drin.x".into()),
    ] {
        assert!(!e.to_string().is_empty());
    }
}
