#[test]
fn selection_outline_uses_vanilla_pixel_width() {
    for width in [640, 1280, 1920] {
        assert_eq!(super::outline_width(width), 2.5);
    }
    assert_eq!(super::outline_width(2560), 2560.0 / 1920.0 * 2.5);
    assert_eq!(super::outline_width(3840), 5.0);
}
#[test]
fn the_projection_center_follows_the_view_bob() {
    use glam::{Mat4, Vec3};
    let projection = super::world_projection(70.0, 16.0 / 9.0, 512.0);
    let view = crate::camera::view_matrix(30.0, 20.0);
    let eye = super::view::projection_center(projection * view).unwrap();
    assert!(eye.length() < 1e-5, "{eye}");
    // A pose translated by the bob: the eye is where the pose's inverse
    // takes the view's origin.
    let bob = Mat4::from_rotation_z(0.02) * Mat4::from_translation(Vec3::new(0.03, -0.08, 0.0));
    let expected = (bob * view).inverse().transform_point3(Vec3::ZERO);
    let eye = super::view::projection_center(projection * bob * view).unwrap();
    assert!(eye.distance(expected) < 1e-5, "{eye} {expected}");
    assert!(expected.length() > 0.05);
    assert!(
        super::view::projection_center(Mat4::orthographic_rh(-1.0, 1.0, -1.0, 1.0, 0.0, 1.0))
            .is_none()
    );
}
#[test]
fn indirect_draws_are_validated_only_in_debug_builds_and_on_directx_12() {
    let validated = |backends| {
        super::instance_descriptor(backends, None, false, wgpu::Dx12Compiler::Fxc)
            .flags
            .contains(wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
    };
    if std::env::var_os("WGPU_VALIDATION_INDIRECT_CALL").is_none()
        && std::env::var_os("WGPU_BACKEND").is_none()
    {
        assert_eq!(validated(wgpu::Backends::default()), cfg!(debug_assertions));
        assert_eq!(validated(wgpu::Backends::VULKAN), cfg!(debug_assertions));
        assert_eq!(
            validated(wgpu::Backends::DX12),
            cfg!(debug_assertions) || cfg!(windows)
        );
    }
}
#[test]
fn far_faces_a_hair_apart_keep_their_depth_order() {
    let m = super::world_projection(70.0, 16.0 / 9.0, 768.0);
    let depth = |distance: f32| {
        let clip = m * glam::Vec4::new(0.0, 0.0, -distance, 1.0);
        clip.z / clip.w
    };
    // fire_side at 150 blocks, 0.01 pixel in front of the block it burns on.
    let (block, fire) = (depth(150.0), depth(150.0 - 0.01 / 16.0));
    assert!(fire > block, "{fire} {block}");
    assert!((0.0..=1.0).contains(&block));
    assert!((depth(0.05) - 1.0).abs() < 1e-6);
}
#[test]
fn selection_outline_has_vanilla_perspective_layering() {
    assert_eq!(
        super::outline_params(1280, 720),
        [1280.0, 720.0, 2.5, 0.99975586]
    );
    assert_eq!(
        super::outline_params(3840, 0),
        [3840.0, 1.0, 5.0, 0.99975586]
    );
}
#[test]
fn selection_outline_preserves_shape_edges_without_inflation() {
    let edges = [[2.0, 97.5, 3.0, 3.0, 97.5, 3.0]];
    assert_eq!(
        super::outline_vertices(&edges, glam::DVec3::new(0.5, 98.62, 0.5)),
        vec![[
            1.5,
            (97.5 - 98.62) as f32,
            2.5,
            2.5,
            (97.5 - 98.62) as f32,
            2.5
        ]]
    );
    assert!(super::outline_vertices(&[], glam::DVec3::ZERO).is_empty());
}
#[test]
fn zero_z_row_pins_clip_depth_to_zero_without_moving_xyw() {
    for view in [
        crate::camera::view_matrix(37.5, -18.0),
        crate::camera::view_matrix_rolled(37.5, -18.0, 12.5),
    ] {
        let proj = super::world_projection(70.0, 16.0 / 9.0, 768.0) * view;
        let pinned = glam::Mat4::from_cols_array_2d(&super::zero_z_row(proj));
        for p in [
            glam::Vec4::new(10.0, 100.0, -30.0, 1.0),
            glam::Vec4::new(-80.0, 25.0, -100.0, 1.0),
            glam::Vec4::new(100.0, -100.0, 100.0, 1.0),
        ] {
            let orig = proj * p;
            let flat = pinned * p;
            assert_eq!(flat.x.to_bits(), orig.x.to_bits());
            assert_eq!(flat.y.to_bits(), orig.y.to_bits());
            assert_eq!(flat.w.to_bits(), orig.w.to_bits());
            assert_eq!(flat.z, 0.0);
        }
    }
}
fn deferrable_sky() -> super::SkyDeferral {
    super::SkyDeferral {
        title: false,
        msaa_on: false,
        sky_visible: true,
        skybox: true,
        end_sky: false,
        custom_sky_drawing: false,
        mod_celestial: false,
        pack_post: false,
        external_pack: false,
        executor_active: false,
        visbuf_active: false,
        world_primitives: false,
        gl_backend: false,
        has_stars: true,
        core_sky_draws_disc: false,
        core_sky_draws_stars: false,
        core_sky_draws_sunrise: false,
    }
}
#[test]
fn should_defer_sky_allows_vanilla_world_and_end_sky() {
    let base = deferrable_sky();
    assert!(super::should_defer_sky(base));
    assert!(super::should_defer_sky(super::SkyDeferral {
        skybox: false,
        end_sky: true,
        ..base
    }));
    // A core/stars override does not block deferral when no stars are drawn (daytime).
    assert!(super::should_defer_sky(super::SkyDeferral {
        has_stars: false,
        core_sky_draws_stars: true,
        ..base
    }));
}
#[test]
fn should_defer_sky_rejects_each_exclusion() {
    let base = deferrable_sky();
    let exclusions = [
        (
            "title",
            super::SkyDeferral {
                title: true,
                ..base
            },
        ),
        (
            "sky_hidden",
            super::SkyDeferral {
                sky_visible: false,
                ..base
            },
        ),
        (
            "no_skybox_or_end_sky",
            super::SkyDeferral {
                skybox: false,
                end_sky: false,
                ..base
            },
        ),
        (
            "msaa",
            super::SkyDeferral {
                msaa_on: true,
                ..base
            },
        ),
        (
            "custom_sky",
            super::SkyDeferral {
                custom_sky_drawing: true,
                ..base
            },
        ),
        (
            "mod_celestial",
            super::SkyDeferral {
                mod_celestial: true,
                ..base
            },
        ),
        (
            "pack_post",
            super::SkyDeferral {
                pack_post: true,
                ..base
            },
        ),
        (
            "external_pack",
            super::SkyDeferral {
                external_pack: true,
                ..base
            },
        ),
        (
            "executor",
            super::SkyDeferral {
                executor_active: true,
                ..base
            },
        ),
        (
            "visbuf",
            super::SkyDeferral {
                visbuf_active: true,
                ..base
            },
        ),
        (
            "world_primitives",
            super::SkyDeferral {
                world_primitives: true,
                ..base
            },
        ),
        (
            "gl_backend",
            super::SkyDeferral {
                gl_backend: true,
                ..base
            },
        ),
        (
            "core_sky_disc",
            super::SkyDeferral {
                core_sky_draws_disc: true,
                ..base
            },
        ),
        (
            "core_sky_stars",
            super::SkyDeferral {
                has_stars: true,
                core_sky_draws_stars: true,
                ..base
            },
        ),
        (
            "core_sky_sunrise",
            super::SkyDeferral {
                core_sky_draws_sunrise: true,
                ..base
            },
        ),
    ];
    for (name, inputs) in exclusions {
        assert!(
            !super::should_defer_sky(inputs),
            "expected deferral disabled for exclusion `{name}`"
        );
    }
}
#[test]
fn lightmap_key_tracks_every_input_and_normalizes_fullbright() {
    let mut sky = super::Sky::default();
    let base = super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, false);
    assert_eq!(
        base,
        super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, false)
    );
    assert_ne!(
        base,
        super::LightmapKey::new(&sky, 0.2, 0.5, 0.2, 0.05, 0.3, false)
    );
    assert_ne!(
        base,
        super::LightmapKey::new(&sky, 0.1, 0.6, 0.2, 0.05, 0.3, false)
    );
    assert_ne!(
        base,
        super::LightmapKey::new(&sky, 0.1, 0.5, 0.3, 0.05, 0.3, false)
    );
    assert_ne!(
        base,
        super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.06, 0.3, false)
    );
    assert_ne!(
        base,
        super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.4, false)
    );
    let full = super::LightmapKey::new(&sky, 0.1, 0.5, 0.2, 0.05, 0.3, true);
    assert_ne!(base, full);

    let mut sky_factor = sky;
    sky_factor.sky_light_factor = 0.25;
    assert_ne!(
        base,
        super::LightmapKey::new(&sky_factor, 0.1, 0.5, 0.2, 0.05, 0.3, false)
    );
    let mut sky_ambient = sky;
    sky_ambient.ambient_light_color = [0.2, 0.3, 0.4];
    assert_ne!(
        base,
        super::LightmapKey::new(&sky_ambient, 0.1, 0.5, 0.2, 0.05, 0.3, false)
    );
    let mut sky_light = sky;
    sky_light.sky_light_color = [0.5, 0.6, 0.7];
    assert_ne!(
        base,
        super::LightmapKey::new(&sky_light, 0.1, 0.5, 0.2, 0.05, 0.3, false)
    );
    let mut sky_tint = sky;
    sky_tint.block_light_tint = [0.8, 0.7, 0.6];
    assert_ne!(
        base,
        super::LightmapKey::new(&sky_tint, 0.1, 0.5, 0.2, 0.05, 0.3, false)
    );

    sky.sky_light_factor = 0.25;
    sky.ambient_light_color = [0.2, 0.3, 0.4];
    sky.sky_light_color = [0.5, 0.6, 0.7];
    sky.block_light_tint = [0.8, 0.7, 0.6];
    // Fullbright overrides every texel to white, so changing sky or effects keeps the same key.
    assert_eq!(
        full,
        super::LightmapKey::new(&sky, 0.9, 1.0, 0.8, 0.4, 0.7, true)
    );
}
#[test]
fn animated_tick_cache_animates_newly_visible_layers_on_same_tick() {
    let mut cache = super::AnimatedTickCache::new(2);

    // First CPU-culled render of tick 10 sees layer 1.
    assert!(!cache.all_done_for(10));
    assert!(cache.needs_culled_pass(10, &[1_u64 << 1, 0]));
    // Repeated renders of tick 10 with the same or subset mask skip animation.
    assert!(!cache.needs_culled_pass(10, &[1_u64 << 1, 0]));
    assert!(!cache.needs_culled_pass(10, &[0, 0]));

    // A previously culled sprite entering view mid-tick (same word or another word)
    // must still trigger animation immediately instead of staying stale.
    assert!(cache.needs_culled_pass(10, &[(1_u64 << 1) | (1_u64 << 5), 0]));
    assert!(!cache.needs_culled_pass(10, &[1_u64 << 5, 0]));
    assert!(cache.needs_culled_pass(10, &[1_u64 << 1, 1_u64 << 3]));
    assert!(!cache.needs_culled_pass(10, &[(1_u64 << 1) | (1_u64 << 5), 1_u64 << 3]));

    // Only a subset ran on tick 10, so an unculled pass still needs to run until marked.
    assert!(!cache.all_done_for(10));
    cache.mark_all(10);
    assert!(cache.all_done_for(10));
    assert!(!cache.needs_culled_pass(10, &[1_u64 << 60, 1_u64 << 63]));

    // Advancing to tick 11 resets cached layers; an empty frame does not run animation,
    // and a sprite becoming visible later on tick 11 still animates.
    assert!(!cache.all_done_for(11));
    assert!(!cache.needs_culled_pass(11, &[0, 0]));
    assert!(cache.needs_culled_pass(11, &[1_u64 << 2, 0]));
    assert!(!cache.needs_culled_pass(11, &[1_u64 << 2, 0]));

    // OOM frame recovery (#13624) clears the cache so the same tick re-animates.
    cache.forget();
    assert!(!cache.all_done_for(11));
    assert!(cache.needs_culled_pass(11, &[1_u64 << 2, 0]));
}
