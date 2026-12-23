//! Naga's MSL writer and `@invariant`, which Metal has since MSL 2.1. The Macs wgpu-hal holds to
//! MSL 2.0 (older Intel GPUs) get the shader without the attribute rather than no shader.

/// The MSL of a vertex stage with an invariant position, for `version`.
fn position(version: (u8, u8)) -> String {
    let module = naga::front::wgsl::parse_str(
        "@vertex fn main(@location(0) p: vec4<f32>) -> @builtin(position) @invariant vec4<f32> {
            return p;
        }",
    )
    .unwrap();
    let info = naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
    let options = naga::back::msl::Options {
        lang_version: version,
        ..Default::default()
    };
    let (source, _) =
        naga::back::msl::write_string(&module, &info, &options, &Default::default()).unwrap();
    source
}

#[test]
fn an_invariant_position_loses_the_attribute_before_msl_2_1() {
    let old = position((2, 0));
    assert!(old.contains("[[position]]"), "{old}");
    let new = position((2, 1));
    assert!(new.contains("[[position, invariant]]"), "{new}");
}
