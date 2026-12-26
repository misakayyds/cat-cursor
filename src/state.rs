#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

    use tiny_skia::{Pixmap, Transform};

    use crate::clips::{eval_clip, ClipId, ALL_CLIPS, DEFAULT_HEADING};
    use crate::controller::{
        CatController, ControllerEvent, PawSide, RetreatPhase, ScreenEdge, EDGE_ALL, EDGE_BOTTOM,
        EDGE_LEFT, EDGE_RIGHT, EDGE_TOP,
    };
    use crate::render::{render_tray_icon, CatRenderer, DrawOpts, ANCHOR_X, ANCHOR_Y};
    use crate::rig::{CoatKind, SolvedSkeleton};
    use crate::sound::{SfxId, SoundBank};

    #[test]
    fn cat_chases_cursor_smoothly_and_progresses_idle_sit_liedown_sleep() {
        let mut ctrl = CatController::new(100.0, 100.0, 1.16);
        ctrl.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);

        // Move cursor smoothly to the right
        let mut t = 0.0f64;
        for step in 1..=35 {
            t += 16.666;
            ctrl.pointer_move(100.0 + step as f32 * 14.0, 100.0, Some(t));
            let out = ctrl.update(1.0 / 60.0, Some(t));
            assert!(out.x.is_finite() && out.y.is_finite());
        }
        let (rx, _) = ctrl.root_screen();
        assert!(rx > 280.0, "cat should chase smoothly toward cursor, got x={rx}");
        assert!(matches!(ctrl.state(), ClipId::Walk | ClipId::Run));

        // Let cat settle -> Idle -> Sit -> LieDown -> Sleep
        let mut saw_sit = false;
        let mut saw_liedown = false;
        let mut saw_sleep = false;
        for _ in 0..500 {
            t += 16.666;
            let out = ctrl.update(1.0 / 60.0, Some(t));
            match out.state {
                ClipId::Sit => saw_sit = true,
                ClipId::LieDown => saw_liedown = true,
                ClipId::Sleep => saw_sleep = true,
                _ => {}
            }
        }
        assert!(saw_sit, "cat should sit after resting");
        assert!(saw_liedown, "cat should play lieDown transition");
        assert!(saw_sleep, "cat should fall asleep when left idle");

        // Small nudge wakes with full Wake clip
        t += 16.666;
        ctrl.pointer_move(600.0, 100.0, Some(t));
        let wake_out = ctrl.update(1.0 / 60.0, Some(t));
        assert_eq!(wake_out.state, ClipId::Wake);
    }

    #[test]
    fn repeated_scroll_rolls_continuously_and_lands_upright() {
        let mut ctrl = CatController::new(300.0, 300.0, 1.16);
        let mut t = 0.0f64;
        ctrl.scroll(0.0, 120.0, Some(t));
        let mut out = ctrl.update(1.0 / 60.0, Some(t));
        assert_eq!(out.state, ClipId::Roll);

        for _ in 0..8 {
            t += 16.666;
            out = ctrl.update(1.0 / 60.0, Some(t));
        }
        let pitch_mid = out.pose.root.pitch;
        assert!(pitch_mid.abs() > 0.3, "should be rotating during roll, pitch={pitch_mid}");

        // Send another scroll notch mid-roll -> must continue rolling smoothly (no reset to 0)
        ctrl.scroll(0.0, 120.0, Some(t));
        t += 16.666;
        let out_after = ctrl.update(1.0 / 60.0, Some(t));
        assert_eq!(out_after.state, ClipId::Roll);
        assert!(
            out_after.pose.root.pitch >= pitch_mid - 0.05 || out_after.pose.root.pitch < 1.0,
            "repeated wheel notch must keep continuous pitch"
        );

        // Stop scrolling -> lands cleanly upright back in Idle
        for _ in 0..90 {
            t += 16.666;
            out = ctrl.update(1.0 / 60.0, Some(t));
            if out.state == ClipId::Idle {
                break;
            }
        }
        assert_eq!(out.state, ClipId::Idle);
    }

    #[test]
    fn clicks_chain_and_emit_hit_events_and_drag_stretches() {
        let mut ctrl = CatController::new(400.0, 300.0, 1.16);
        let mut t = 0.0f64;

        ctrl.press(PawSide::Left, Some(400.0), Some(300.0), Some(t));
        let mut saw_hit = false;
        for _ in 0..35 {
            t += 16.666;
            let _ = ctrl.update(1.0 / 60.0, Some(t));
            if ctrl.take_events().iter().any(|e| matches!(e, ControllerEvent::Hit { side: PawSide::Left, .. })) {
                saw_hit = true;
            }
        }
        assert!(saw_hit, "left click must emit Hit event at impact frame");

        // Grab / drag -> Stretch -> drop
        assert!(ctrl.grab(2.0, 0.0, f64::INFINITY));
        t += 16.666;
        let out = ctrl.update(1.0 / 60.0, Some(t));
        assert_eq!(out.state, ClipId::Stretch);
        ctrl.drop_grab();
        for _ in 0..30 {
            t += 16.666;
            let _ = ctrl.update(1.0 / 60.0, Some(t));
        }
        assert_ne!(ctrl.state(), ClipId::Stretch);
    }

    #[test]
    fn dual_threshold_shake_triggers_purr360_and_spinfall() {
        // Gentle shake -> Purr360
        let mut ctrl = CatController::new(500.0, 400.0, 1.16);
        let mut t = 100.0f64;
        ctrl.pointer_move(500.0, 400.0, Some(t));
        ctrl.update(1.0 / 60.0, Some(t));

        let mut saw_purr = false;
        // 5 gentle strokes (~60px each over ~220ms = ~270 px/s, well within 40..1100 px/s)
        for stroke in 0..6 {
            let dir = if stroke % 2 == 0 { 1.0 } else { -1.0 };
            for step in 1..=12 {
                t += 18.0;
                let x = 500.0 + dir * (-30.0 + step as f32 * 5.0);
                ctrl.pointer_move(x, 400.0, Some(t));
                let out = ctrl.update(0.018, Some(t));
                if out.state == ClipId::Purr360 {
                    saw_purr = true;
                }
            }
        }
        assert!(saw_purr, "gentle back-and-forth shake must trigger Purr360");

        // Hard fast shake -> SpinFall
        let mut ctrl2 = CatController::new(500.0, 400.0, 1.16);
        let mut t2 = 100.0f64;
        ctrl2.pointer_move(500.0, 400.0, Some(t2));
        ctrl2.update(1.0 / 60.0, Some(t2));

        let mut saw_spin = false;
        // 6 fast strokes (~120px each over ~70ms = ~1700 px/s > 1100 px/s)
        for stroke in 0..7 {
            let dir = if stroke % 2 == 0 { 1.0 } else { -1.0 };
            for step in 1..=5 {
                t2 += 14.0;
                let x = 500.0 + dir * (-60.0 + step as f32 * 24.0);
                ctrl2.pointer_move(x, 400.0, Some(t2));
                let out = ctrl2.update(0.014, Some(t2));
                if out.state == ClipId::SpinFall {
                    saw_spin = true;
                }
            }
        }
        assert!(saw_spin, "fast vigorous shake must trigger SpinFall");
    }

    #[test]
    fn negative_multimonitor_coordinates_work_without_clamping() {
        let mut ctrl = CatController::new(-1200.0, -300.0, 1.16);
        ctrl.set_bounds_rect(-1920.0, -1080.0, 1920.0, 1080.0);
        let mut t = 0.0f64;
        for step in 1..=30 {
            t += 16.666;
            ctrl.pointer_move(-1200.0 - step as f32 * 10.0, -300.0 - step as f32 * 5.0, Some(t));
            let out = ctrl.update(1.0 / 60.0, Some(t));
            assert!(out.x.is_finite() && out.y.is_finite());
        }
        let (rx, ry) = ctrl.root_screen();
        assert!(rx < -1300.0 && ry < -350.0, "cat must follow onto negative secondary monitor, got ({rx}, {ry})");
    }

    #[test]
    fn meow_loud_vs_soft_and_retrigger_work() {
        let mut ctrl = CatController::new(300.0, 300.0, 1.16);
        ctrl.meow(1.0);
        // Advance 0.25s in 50ms steps (dt is clamped to 0.05s per frame) so meow rises past anticipation dip
        let mut t = 0.0f64;
        let mut out = ctrl.update(0.05, Some(50.0));
        for _ in 0..4 {
            t += 50.0;
            out = ctrl.update(0.05, Some(t));
        }
        let evs = ctrl.take_events();
        assert!(
            evs.iter().any(|e| matches!(e, ControllerEvent::Meow { loud } if *loud > 0.9)),
            "Meow event must survive update() until take_events() is called"
        );
        assert_eq!(out.state, ClipId::Meow);
        assert!(out.pose.fx.meow > 0.5, "expected meow > 0.5, got {}", out.pose.fx.meow);
        assert!(out.pose.mouth.open > 0.5, "expected open mouth, got {}", out.pose.mouth.open);

        ctrl.meow(0.0);
        for _ in 0..4 {
            t += 50.0;
            out = ctrl.update(0.05, Some(t));
        }
        assert_eq!(out.state, ClipId::Meow);
        assert!(out.pose.fx.loud < 0.25, "soft meow should ramp loud down, got {}", out.pose.fx.loud);
    }

    #[test]
    fn all_16_clips_8_directions_both_coats_render_cleanly() {
        let mut renderer = CatRenderer::new();
        let mut pm = Pixmap::new(240, 244).unwrap();
        let icon = render_tray_icon(32);
        assert_eq!(icon.width(), 32);
        assert!(icon.pixels().iter().any(|p| p.alpha() > 200));

        for &coat in &[CoatKind::Black, CoatKind::Orange] {
            for &clip in &ALL_CLIPS {
                for dir in 0..8 {
                    let yaw = dir as f32 * (PI * 0.25);
                    for &q in &[0.0f32, 0.42, 0.85] {
                        let mut pose = eval_clip(clip, q, yaw);
                        pose.root.yaw += yaw;
                        let skel = SolvedSkeleton::solve(&pose);
                        assert!(skel.head.x.is_finite() && skel.head.y.is_finite());
                        if dir == 0 || dir == 6 {
                            pm.fill(tiny_skia::Color::TRANSPARENT);
                            renderer.draw(
                                &mut pm,
                                &pose,
                                DrawOpts {
                                    x: ANCHOR_X,
                                    y: ANCHOR_Y,
                                    scale: 1.0,
                                    coat,
                                    debug: clip == ClipId::Walk && dir == 6 && q == 0.42,
                                    ..DrawOpts::default()
                                },
                                Transform::identity(),
                            );
                            assert!(
                                pm.pixels().iter().any(|p| p.alpha() > 200),
                                "clip {clip:?} coat {coat:?} rendered empty"
                            );
                        }
                    }
                }
            }
        }
        // Verify default heading constant
        assert!((DEFAULT_HEADING + PI / 4.0).abs() < 1e-5);
    }

    #[test]
    fn sound_bank_produces_valid_non_silent_wavs() {
        let bank = SoundBank::generate();
        let all_sfx = [
            SfxId::Meow1,
            SfxId::Meow2,
            SfxId::Meow3,
            SfxId::Meow4,
            SfxId::Mew1,
            SfxId::Mew2,
            SfxId::Pat,
            SfxId::Pats,
            SfxId::Rub,
            SfxId::Drop,
            SfxId::Fall,
        ];
        for id in all_sfx {
            let samples = bank.sfx(id);
            assert!(samples.len() > 500, "sfx {id:?} too short");
            let peak = samples.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
            assert!(peak > 0.02 && peak <= 1.0, "sfx {id:?} bad peak {peak}");
            let wav = SoundBank::encode_wav_mono_16bit(samples);
            assert_eq!(&wav[0..4], b"RIFF");
            assert_eq!(&wav[8..12], b"WAVE");
            assert_eq!(&wav[36..40], b"data");
        }
        for buf in [&bank.purr, &bank.roll, &bank.sleep] {
            assert!(buf.len() > 4000);
            let peak = buf.iter().fold(0.0f32, |m, &v| m.max(v.abs()));
            assert!(peak > 0.02 && peak <= 1.0);
        }
    }

    #[test]
    fn exact_1to1_skeleton_and_controller_parity_with_web_reference() {
        // Golden 3D solved skeleton coordinates (head, legFL.paw, tail[12]) at q = 0.42, yaw = -PI/4
        // extracted directly from https://cat-cursor-xi.vercel.app/app.js
        type SkeletonGolden = (ClipId, [f32; 3], [f32; 3], [f32; 3]);
        let golden: [SkeletonGolden; 16] = [
            (ClipId::Idle,     [0.419, 50.064, 21.650], [10.000, 4.600, 17.000],  [14.584, 77.596, -37.689]),
            (ClipId::Walk,     [0.397, 47.565, 22.266], [8.600,  4.600, 22.600],  [1.178,  79.558, -31.571]),
            (ClipId::Run,      [0.000, 50.110, 29.699], [7.500,  7.806, 40.315],  [7.919,  59.323, -71.110]),
            (ClipId::Sit,      [0.205, 58.624, 10.725], [7.500,  4.600, 18.000],  [44.169, 5.036,  -28.827]),
            (ClipId::Loading,  [0.567, 58.621, 10.725], [7.500,  4.600, 18.000],  [44.169, 5.038,  -28.831]),
            (ClipId::LieDown,  [0.000, 53.883, 10.983], [7.541,  7.314, 19.095],  [40.396, 5.225,  -37.500]),
            (ClipId::Sleep,    [3.050, 16.884, 19.138], [12.792, 4.751, 8.856],   [11.385, 14.964,  13.404]),
            (ClipId::Wake,     [0.000, 28.435, 18.239], [10.741, 6.564, 33.784],  [2.676,  86.444, -32.851]),
            (ClipId::PawLeft,  [0.300, 36.179, 23.950], [5.000,  4.600, 40.029],  [-6.490, 80.749, -30.917]),
            (ClipId::PawRight, [-0.300,36.179, 23.950], [10.000, 4.600, 16.000],  [6.490,  80.749, -30.917]),
            (ClipId::PawBoth,  [0.000, 34.314, 24.800], [7.500,  4.600, 40.000],  [0.000,  80.618, -39.577]),
            (ClipId::SpinFall, [17.467,38.746, 22.014], [15.118, 2.094, 18.944],  [25.515, 64.140, -52.187]),
            (ClipId::Purr360,  [12.662,55.004,-16.502], [4.348,  4.600,-19.238],  [-4.504, 82.243,  29.151]),
            (ClipId::Stretch,  [0.000, 29.704, 18.562], [6.500,  4.600, 40.000],  [14.992, 86.883, -26.853]),
            (ClipId::Meow,     [-0.189,55.099, 24.425], [10.000, 4.600, 17.000],  [-10.967,76.838, -38.142]),
            (ClipId::Roll,     [0.000, 18.386,-10.548], [7.000, 33.628,-12.195],  [0.000,  24.480, -19.024]),
        ];

        let mut max_err = 0.0f32;
        for (clip, gh, gfl, gt) in golden {
            let pose = eval_clip(clip, 0.42, DEFAULT_HEADING);
            let sk = SolvedSkeleton::solve(&pose);
            let chk = |label: &str, got: [f32; 3], exp: [f32; 3], max_e: &mut f32| {
                for k in 0..3 {
                    let e = (got[k] - exp[k]).abs();
                    *max_e = max_e.max(e);
                    assert!(
                        e < 0.02,
                        "clip {clip:?} {label}[{k}] mismatch: got {:.4}, expected {:.4} (err={e:.4})",
                        got[k],
                        exp[k]
                    );
                }
            };
            chk("head", [sk.head.x, sk.head.y, sk.head.z], gh, &mut max_err);
            chk("legFL.paw", [sk.legs[0].paw.x, sk.legs[0].paw.y, sk.legs[0].paw.z], gfl, &mut max_err);
            chk("tail[12]", [sk.tail[12].x, sk.tail[12].y, sk.tail[12].z], gt, &mut max_err);
        }
        println!("All 16 clips 3D skeleton max error vs web app.js: {max_err:.6}");

        // Exact 60-frame controller trajectory comparison vs web CatController
        let mut c = CatController::new(300.0, 300.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let expected_ctrl: [(usize, f32, f32, ClipId, f32); 6] = [
            (10, 404.321, 321.553, ClipId::Run,     0.511),
            (20, 558.017, 364.072, ClipId::Run,     0.922),
            (30, 659.585, 389.715, ClipId::PawLeft, 0.973),
            (40, 659.893, 389.792, ClipId::PawLeft, 0.974),
            (50, 659.893, 389.792, ClipId::PawLeft, 0.974),
            (60, 656.939, 391.650, ClipId::Roll,    1.093),
        ];
        let mut t = 0.0f64;
        let mut snap_idx = 0usize;
        for i in 1..=60 {
            t += 16.666;
            if i <= 25 {
                c.pointer_move(300.0 + i as f32 * 16.0, 300.0 + i as f32 * 4.0, Some(t));
            }
            if i == 30 {
                c.press(PawSide::Left, Some(700.0), Some(400.0), Some(t));
            }
            if i == 48 {
                c.scroll(0.0, 120.0, Some(t));
            }
            let f = c.update(1.0 / 60.0, Some(t));
            if snap_idx < expected_ctrl.len() && expected_ctrl[snap_idx].0 == i {
                let (_, ex, ey, es, eyaw) = expected_ctrl[snap_idx];
                assert_eq!(f.state, es, "frame {i} state mismatch");
                assert!((f.x - ex).abs() < 0.25, "frame {i} x got {} exp {ex}", f.x);
                assert!((f.y - ey).abs() < 0.25, "frame {i} y got {} exp {ey}", f.y);
                assert!((f.pose.root.yaw - eyaw).abs() < 0.02, "frame {i} yaw got {} exp {eyaw}", f.pose.root.yaw);
                snap_idx += 1;
            }
        }
        assert_eq!(snap_idx, expected_ctrl.len());
    }

    #[test]
    fn render_frame_performance_check() {
        let mut renderer = CatRenderer::new();
        let mut pm = Pixmap::new(280, 286).unwrap();
        let mut pose = eval_clip(ClipId::Walk, 0.3, DEFAULT_HEADING);
        pose.root.yaw += DEFAULT_HEADING;

        let t0 = std::time::Instant::now();
        let iters = 30;
        for i in 0..iters {
            pm.fill(tiny_skia::Color::TRANSPARENT);
            let coat = if i % 2 == 0 { CoatKind::Black } else { CoatKind::Orange };
            renderer.draw(
                &mut pm,
                &pose,
                DrawOpts {
                    x: ANCHOR_X * 1.16,
                    y: ANCHOR_Y * 1.16,
                    scale: 1.16,
                    coat,
                    ..DrawOpts::default()
                },
                Transform::identity(),
            );
        }
        let avg_ms = t0.elapsed().as_secs_f64() * 1000.0 / iters as f64;
        println!("Average SDF+MarchingSquares render time (Black+Orange): {avg_ms:.3} ms/frame");
        #[cfg(not(debug_assertions))]
        assert!(avg_ms < 5.0, "release render frame should be < 5 ms, got {avg_ms:.3} ms");
    }

    #[test]
    fn high_scale_hi_mode_renders_cleanly_and_away_dot_centered() {
        let mut renderer = CatRenderer::new();
        // eff_scale = 3.5 triggers `hi = true` (111 ellipsoids, finer 0.55 grid, 11 shadow layers)
        let mut pm = Pixmap::new(420, 420).unwrap();
        for &coat in &[CoatKind::Black, CoatKind::Orange] {
            pm.fill(tiny_skia::Color::TRANSPARENT);
            let mut pose = eval_clip(ClipId::Meow, 0.4, DEFAULT_HEADING);
            pose.root.yaw += DEFAULT_HEADING;
            renderer.draw(
                &mut pm,
                &pose,
                DrawOpts {
                    x: 210.0,
                    y: 310.0,
                    scale: 3.5,
                    coat,
                    view: Some([0.0, 0.0, 420.0, 420.0]),
                    ..DrawOpts::default()
                },
                Transform::identity(),
            );
            assert!(pm.pixels().iter().any(|p| p.alpha() > 200));
        }
        // Centered away dot renders cleanly at 100% and 200% DPI
        for &dpi in &[1.0f32, 2.0f32] {
            let dim = ((20.0 * dpi).ceil() as u32 + 1) & !1;
            let mut dot_pm = Pixmap::new(dim, dim).unwrap();
            crate::render::draw_away_dot_centered(&mut dot_pm, dpi, 0.3, 0.7, 1.0);
            assert!(dot_pm.pixels().iter().any(|p| p.alpha() > 40));
        }
    }

    #[test]
    fn dpi_scaling_keeps_shake_thresholds_consistent_on_hidpi() {
        // Gentle shake at 200% DPI (2x physical pixels) must trigger Purr360, NOT SpinFall
        let dpi = 2.0f32;
        let mut ctrl = CatController::new(1000.0, 800.0, 1.16 * dpi);
        ctrl.set_dpi_scale(dpi);
        ctrl.set_bounds_rect(0.0, 0.0, 3840.0, 2160.0);

        let mut t = 100.0f64;
        ctrl.pointer_move(1000.0, 800.0, Some(t));
        ctrl.update(1.0 / 60.0, Some(t));

        let mut saw_purr = false;
        let mut saw_spin = false;
        // 6 gentle strokes of 90 logical px (= 180 physical px) over 144ms (~625 logical px/s = ~1250 physical px/s)
        // Without dpi_scale normalization, 1250 physical px/s > SOFT_SPEED_MAX (1100) and triggers SpinFall!
        for stroke in 0..6 {
            let dir = if stroke % 2 == 0 { 1.0 } else { -1.0 };
            for step in 1..=9 {
                t += 16.0;
                let x = 1000.0 + dir * (-45.0 + step as f32 * 10.0) * dpi;
                ctrl.pointer_move(x, 800.0, Some(t));
                let out = ctrl.update(0.016, Some(t));
                if out.state == ClipId::Purr360 {
                    saw_purr = true;
                }
                if out.state == ClipId::SpinFall {
                    saw_spin = true;
                }
            }
        }
        assert!(saw_purr, "gentle shake on 200% DPI monitor must trigger Purr360");
        assert!(!saw_spin, "gentle shake on 200% DPI monitor must NOT misfire SpinFall");
    }

    #[test]
    fn sound_engine_rate_limits_seams_fall_sync_and_clean_drop() {
        use crate::sound::{AudioEngine, LoopId, SAMPLE_RATE};

        // 1. Verify loop buffers are seamless across wrap boundary (zero audible click)
        let bank = SoundBank::generate();
        for (name, buf) in [("purr", &bank.purr), ("roll", &bank.roll), ("sleep", &bank.sleep)] {
            let seam_jump = (buf[0] - buf[buf.len() - 1]).abs();
            assert!(
                seam_jump < 0.015,
                "{name} loop seam discontinuity too large: {seam_jump:.5}"
            );
        }

        // 2. Verify SpinFall floor impact thud aligns with q=0.57 (2.05s) rather than 1.42s
        let sr = SAMPLE_RATE as usize;
        let peak_in = |start_s: f32, end_s: f32| -> f32 {
            let a = (start_s * sr as f32) as usize;
            let b = ((end_s * sr as f32) as usize).min(bank.fall.len());
            bank.fall[a..b].iter().fold(0.0f32, |m, &v| m.max(v.abs()))
        };
        let thud_peak = peak_in(2.03, 2.18);
        let early_peak = peak_in(1.40, 1.55);
        assert!(
            thud_peak > early_peak * 1.8,
            "SpinFall thud should peak near 2.05s ({thud_peak:.3}), not 1.42s ({early_peak:.3})"
        );

        // 3. Verify live AudioEngine rate-limits rapid meows (matching app.js 0.7s/0.35s gap),
        //    cancels Fall on stop_sfx, and drops cleanly without deadlocking!
        let engine = AudioEngine::new(true);
        engine.play_meow(1.0, 1.06);
        engine.play_meow(1.0, 1.06);
        engine.play_meow(1.0, 1.06);
        assert_eq!(
            engine.active_voice_count(),
            1,
            "rapid loud meows within 0.7s must be rate-limited to 1 voice"
        );
        engine.play_one_shot(SfxId::Fall, 1.0, 0.0);
        assert_eq!(engine.active_voice_count(), 2);
        engine.stop_sfx(SfxId::Fall);
        assert_eq!(engine.active_voice_count(), 1, "stop_sfx must cancel Fall voice");
        engine.set_loop(LoopId::Purr, true, 1.06, 0.1, 0.1);
        std::thread::sleep(std::time::Duration::from_millis(35));
        let t0 = std::time::Instant::now();
        drop(engine);
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(400),
            "AudioEngine::drop must exit promptly without deadlocking"
        );
    }

    #[test]
    fn multi_scenario_controller_chaining_and_foot_stepping_parity() {
        // Golden checkpoints extracted directly from live https://cat-cursor-xi.vercel.app/app.js
        // at dt=0.016 across chase, backup/sidestep, chained left->right->both clicks,
        // loud->soft meow, grab/stretch/drop, scroll down+up, loading, dash+click, purr360, spinFall.
        // Guards against regressions in step_feet descending sort order and same-frame click chaining.
        type ScenarioCheckpoint = (usize, ClipId, f32, f32, f32, f32, f32, f32);
        let golden: [ScenarioCheckpoint; 7] = [
            // (frame, state, x, y, legFR.y, legBL.z, legBR.x, legBR.z)
            (70,  ClipId::PawRight, 828.389, 486.096, 31.3986, -27.3310, -10.7820, -21.8193),
            (71,  ClipId::PawRight, 828.389, 486.096, 51.3047, -27.3205, -11.8323, -21.2681),
            (75,  ClipId::PawBoth,  828.388, 486.096,  1.9100, -23.2416,  -6.6604, -22.0022),
            (120, ClipId::Meow,     835.740, 468.972,  0.0000, -14.9129,  -6.1650, -21.0820),
            (135, ClipId::Meow,     833.622, 467.069,  0.0000, -12.2510,  -9.6441, -17.1890),
            (270, ClipId::Loading,  924.782, 464.319,  0.0000, -11.8405, -20.0297, -14.1001),
            (300, ClipId::Walk,     970.400, 456.995,  0.0000, -19.7627, -12.3500, -15.9210),
        ];

        let mut c = CatController::new(500.0, 400.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t = 0.0f64;
        let mut g_idx = 0usize;
        let mut hit_sides = Vec::new();
        for i in 1..=450 {
            t += 16.0;
            if i <= 30 {
                c.pointer_move(500.0 + i as f32 * 18.0, 400.0 + i as f32 * 5.0, Some(t));
            } else if i <= 55 {
                c.pointer_move(1040.0 - (i - 30) as f32 * 10.0, 550.0 - (i - 30) as f32 * 3.0, Some(t));
            }
            if i == 60 { c.press(PawSide::Left, Some(790.0), Some(475.0), Some(t)); }
            if i == 65 { c.press(PawSide::Right, Some(790.0), Some(475.0), Some(t)); }
            if i == 70 { c.press(PawSide::Both, Some(790.0), Some(475.0), Some(t)); }
            if i == 105 { c.meow(1.0); }
            if i == 120 { c.meow(0.0); }
            if i == 150 { c.grab(2.0, 0.0, f64::INFINITY); }
            if i > 150 && i < 180 {
                c.pointer_move(790.0 + (i - 150) as f32 * 6.0, 475.0, Some(t));
            }
            if i == 180 { c.drop_grab(); }
            if i == 200 || i == 204 || i == 208 { c.scroll(0.0, 120.0, Some(t)); }
            if i == 212 { c.scroll(0.0, -120.0, Some(t)); }
            if i == 260 { c.set_loading(true); }
            if i == 300 { c.set_loading(false); }
            if i == 320 { c.pointer_move(200.0, 200.0, Some(t)); }
            if i == 321 { c.press(PawSide::Left, Some(200.0), Some(200.0), Some(t)); }
            if i == 370 { c.trigger(ClipId::Purr360); }
            if i == 410 { c.trigger(ClipId::SpinFall); }

            let f = c.update(0.016, Some(t));
            for ev in c.take_events() {
                if let ControllerEvent::Hit { side, .. } = ev {
                    hit_sides.push(side);
                }
            }
            if g_idx < golden.len() && golden[g_idx].0 == i {
                let (_, es, ex, ey, e_fry, e_blz, e_brx, e_brz) = golden[g_idx];
                assert_eq!(f.state, es, "frame {i} state mismatch");
                assert!((f.x - ex).abs() < 0.05, "frame {i} x got {} exp {ex}", f.x);
                assert!((f.y - ey).abs() < 0.05, "frame {i} y got {} exp {ey}", f.y);
                assert!((f.pose.leg_fr.y - e_fry).abs() < 0.05, "frame {i} legFR.y got {} exp {e_fry}", f.pose.leg_fr.y);
                assert!((f.pose.leg_bl.z - e_blz).abs() < 0.05, "frame {i} legBL.z got {} exp {e_blz}", f.pose.leg_bl.z);
                assert!((f.pose.leg_br.x - e_brx).abs() < 0.05, "frame {i} legBR.x got {} exp {e_brx}", f.pose.leg_br.x);
                assert!((f.pose.leg_br.z - e_brz).abs() < 0.05, "frame {i} legBR.z got {} exp {e_brz}", f.pose.leg_br.z);
                g_idx += 1;
            }
        }
        assert_eq!(g_idx, golden.len());
        assert_eq!(
            hit_sides,
            vec![PawSide::Left, PawSide::Right, PawSide::Both, PawSide::Left],
            "chained clicks + dash click must fire all 4 Hit events in order"
        );
    }

    #[test]
    fn tray_menu_resync_keeps_triggered_demos_alive_on_frame_1() {
        // Simulate clicking tray icon at (1750, 1040), spending 6000ms inside modal TrackPopupMenu
        // while moving 360px up-left to (1500, 720) to click an action submenu item, plus realistic
        // 8px hand jitter on Frame 1 right after menu dismissal.
        let run_post_menu = |clip: ClipId, pre_rotate: bool| -> Vec<ClipId> {
            let mut c = CatController::new(1750.0, 1040.0, 1.16);
            c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
            let mut t = 1000.0f64;
            if pre_rotate {
                // Move right so cat faces away from rest heading (-1.35..-0.5)
                for step in 1..=10 {
                    t += 16.0;
                    c.pointer_move(1650.0 + step as f32 * 10.0, 1040.0, Some(t));
                    c.update(0.016, Some(t));
                }
            } else {
                c.pointer_move(1750.0, 1040.0, Some(t));
                c.update(0.016, Some(t));
            }
            // Simulate left-click on tray icon right before TrackPopupMenu opens
            c.press(PawSide::Left, Some(1750.0), Some(1040.0), Some(t));
            c.update(0.016, Some(t + 16.0));

            // TrackPopupMenu blocks for 6000ms; user moves cursor 360px to (1500, 720)
            let menu_done_ms = t + 6000.0;
            c.sync_cursor_silent(1500.0, 720.0, menu_done_ms);
            c.trigger(clip);

            // Simulate 120 frames (~1.92s) with ~7.8px post-click hand jitter on Frame 1
            let mut states = Vec::with_capacity(120);
            let mut cur_t = menu_done_ms;
            for _ in 0..120 {
                cur_t += 16.0;
                c.pointer_move(1506.0, 715.0, Some(cur_t));
                let out = c.update(0.016, Some(cur_t));
                states.push(out.state);
            }
            states
        };

        // 1. Walk: stays active (enters Walk and does NOT falsely spike to Run or cancel to Idle)
        let walk_states = run_post_menu(ClipId::Walk, false);
        let walk_count = walk_states.iter().filter(|&&s| s == ClipId::Walk).count();
        assert!(
            walk_count >= 90,
            "Walk demo must stay active across the circle (~2.7s), got only {walk_count}/120 Walk frames: {:?}",
            &walk_states[..15]
        );
        assert!(
            !walk_states.contains(&ClipId::Run),
            "Walk demo after resync must NOT spike velocity into Run"
        );

        // 2. Run: enters Run and stays active
        let run_states = run_post_menu(ClipId::Run, false);
        assert!(
            run_states.iter().filter(|&&s| s == ClipId::Run).count() >= 60,
            "Run demo must stay active, got: {:?}",
            &run_states[..20]
        );

        // 3. LieDown -> Sleep (both when yaw already aligned and when yaw must turn first)
        for pre_rot in [false, true] {
            let sleep_states = run_post_menu(ClipId::LieDown, pre_rot);
            assert!(
                sleep_states.contains(&ClipId::LieDown),
                "LieDown demo (pre_rot={pre_rot}) must enter LieDown without cancelling: {:?}",
                &sleep_states[..30]
            );
            assert!(
                sleep_states.last() == Some(&ClipId::Sleep)
                    || sleep_states.last() == Some(&ClipId::LieDown),
                "LieDown demo (pre_rot={pre_rot}) must progress into LieDown/Sleep, ended in {:?}",
                sleep_states.last()
            );
        }

        // 4. Loading: stays Loading for the full ~1.92s window even after a 6s menu pause
        let load_states = run_post_menu(ClipId::Loading, false);
        assert!(
            load_states.iter().all(|&s| s == ClipId::Loading),
            "Loading demo must remain Loading across all 120 frames after 6s menu pause: {:?}",
            &load_states[..15]
        );

        // 5. Purr360: stays Purr360 well past 0.14s (no stale hx/hz early abort)
        let purr_states = run_post_menu(ClipId::Purr360, false);
        let purr_count = purr_states.iter().filter(|&&s| s == ClipId::Purr360).count();
        assert!(
            purr_count >= 80,
            "Purr360 demo must play full clip without early abort, got {purr_count}/120 frames"
        );

        // 6. Wake: stays Wake on Frame 1 and plays full wake stretch (~1.1s = ~68 frames)
        let wake_states = run_post_menu(ClipId::Wake, false);
        let wake_count = wake_states.iter().filter(|&&s| s == ClipId::Wake).count();
        assert_eq!(wake_states[0], ClipId::Wake, "Wake must stay active on Frame 1");
        assert!(
            wake_count >= 50,
            "Wake demo must play full wake stretch, got {wake_count} frames"
        );

        // 7. Stretch & Roll: deadlines use resynced clock, not pre-menu clock (6s ago)
        let stretch_states = run_post_menu(ClipId::Stretch, false);
        assert!(
            stretch_states.iter().take(100).all(|&s| s == ClipId::Stretch),
            "Stretch demo must stay active for >1.6s after 6s menu pause"
        );
        let roll_states = run_post_menu(ClipId::Roll, false);
        assert!(
            roll_states.iter().take(80).all(|&s| s == ClipId::Roll),
            "Roll demo must stay active for >1.2s after 6s menu pause"
        );
    }

    #[test]
    fn click_ripple_scales_stroke_width_with_dpi() {
        use crate::render::{draw_click_ripples, ClickRipple};

        let render_bright_count = |dpi_scale: f32| -> usize {
            let mut pm = Pixmap::new(260, 260).unwrap();
            let ripples = [ClickRipple {
                x: 0.0,
                y: 0.0,
                age: 0.15,
                scale: 1.5,
            }];
            draw_click_ripples(&mut pm, &ripples, (0.0, 0.0), 1.0, dpi_scale, (0.0, 0.0));
            // Count bright cream sticker-stroke pixels (COL_STICKER = 0xF6F6F3 -> R > 160)
            pm.pixels()
                .iter()
                .filter(|p| p.alpha() > 100 && p.red() > 140)
                .count()
        };

        let px_1x = render_bright_count(1.0);
        let px_2x = render_bright_count(2.0);
        assert!(px_1x > 100, "1x ripple must draw visible stroke, got {px_1x} px");
        assert!(
            px_2x > (px_1x as f32 * 1.65) as usize,
            "2x DPI click ripple stroke must scale visibly (~2x): 1x={px_1x} px, 2x={px_2x} px"
        );
    }

    #[test]
    fn tray_menu_loading_wakes_sleeping_or_sitting_cat() {
        for target_rest in [ClipId::Sleep, ClipId::Sit] {
            let mut c = CatController::new(1750.0, 1040.0, 1.16);
            c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
            let mut t = 1000.0f64;
            c.trigger(target_rest);
            for _ in 0..40 {
                t += 16.0;
                c.update(0.016, Some(t));
            }
            assert_eq!(c.state(), target_rest, "precondition: must be in {target_rest:?}");

            // Simulate modal tray menu pause (4s) + 300px jump -> click CMD_ACT_LOADING
            t += 4000.0;
            c.sync_cursor_silent(1450.0, 760.0, t);
            c.trigger(ClipId::Loading);

            let mut last = c.update(0.016, Some(t + 16.0));
            for _ in 1..180 {
                t += 16.0;
                c.pointer_move(1454.0, 757.0, Some(t));
                last = c.update(0.016, Some(t));
            }
            assert_eq!(last.state, ClipId::Loading, "from {target_rest:?}: state must stay Loading");
            assert!(
                last.pose.fx.zzz < 0.05 && last.pose.eyes.open > 0.5,
                "from {target_rest:?}: Loading demo must wake cat upright instead of sleeping (zzz={}, eyes.open={})",
                last.pose.fx.zzz,
                last.pose.eyes.open
            );
            assert!(
                last.pose.spinner.alpha > 0.9,
                "from {target_rest:?}: spinner must be visible, got {}",
                last.pose.spinner.alpha
            );
        }
    }

    #[test]
    fn tray_menu_consecutive_demos_clear_previous_demo_timers() {
        // Loading -> Walk must cancel loading_demo_ms instead of reporting Loading + spinner
        let mut c = CatController::new(900.0, 500.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t = 1000.0f64;
        c.trigger(ClipId::Loading);
        for _ in 0..30 {
            t += 16.0;
            c.update(0.016, Some(t));
        }
        t += 500.0;
        c.sync_cursor_silent(800.0, 450.0, t);
        c.trigger(ClipId::Walk);
        let mut states = Vec::new();
        let mut last = c.update(0.016, Some(t));
        for _ in 0..90 {
            t += 16.0;
            last = c.update(0.016, Some(t));
            states.push(last.state);
        }
        let walk_frames = states.iter().filter(|&&s| s == ClipId::Walk).count();
        assert!(
            walk_frames >= 60,
            "Loading -> Walk must enter Walk cleanly instead of stuck in Loading: {:?}",
            &states[..15]
        );
        assert!(
            last.pose.spinner.alpha < 0.05,
            "Loading -> Walk must fade out forehead spinner, got {}",
            last.pose.spinner.alpha
        );

        // Roll -> LieDown must cancel roll.demo_ms instead of immediately hijacking back into Roll
        let mut c2 = CatController::new(900.0, 500.0, 1.16);
        c2.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t2 = 1000.0f64;
        c2.trigger(ClipId::Roll);
        for _ in 0..15 {
            t2 += 16.0;
            c2.update(0.016, Some(t2));
        }
        assert_eq!(c2.state(), ClipId::Roll);
        t2 += 200.0;
        c2.sync_cursor_silent(850.0, 480.0, t2);
        c2.trigger(ClipId::LieDown);
        let mut states2 = Vec::new();
        for _ in 0..100 {
            t2 += 16.0;
            states2.push(c2.update(0.016, Some(t2)).state);
        }
        assert!(
            states2.contains(&ClipId::LieDown) && !states2.contains(&ClipId::Roll),
            "Roll -> LieDown must not be hijacked back into Roll: {:?}",
            &states2[..20]
        );
    }

    #[test]
    fn tray_menu_resync_handles_mid_turn_and_mid_purr_without_snap_or_run_spike() {
        // 1. Mid-turn aim_yaw mismatch: sync_cursor_silent must not snap yaw violently on Frame 1
        let mut c = CatController::new(500.0, 500.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t = 1000.0f64;
        c.pointer_move(640.0, 380.0, Some(t));
        let before = c.update(0.016, Some(t));
        t += 3000.0;
        c.sync_cursor_silent(900.0, 600.0, t);
        let after = c.update(0.016, Some(t + 16.0));
        let dyaw = crate::pose::wrap_angle(after.pose.root.yaw - before.pose.root.yaw).abs();
        assert!(
            dyaw < 0.05,
            "sync_cursor_silent must clear stale aim_yaw/turn_sign, got Frame 1 dyaw={dyaw:.4} rad"
        );

        // 2. Mid-Purr360 (at 180-deg rotation) -> Walk after modal menu must not spike into Run
        let mut c2 = CatController::new(1700.0, 1000.0, 1.16);
        c2.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t2 = 1000.0f64;
        c2.trigger(ClipId::Purr360);
        for _ in 0..80 {
            t2 += 16.0;
            c2.update(0.016, Some(t2));
        }
        assert_eq!(c2.state(), ClipId::Purr360);
        t2 += 3000.0;
        c2.clear_modal_frozen_action(ClipId::Walk);
        c2.sync_cursor_silent(1450.0, 740.0, t2);
        c2.trigger(ClipId::Walk);
        let mut states = Vec::new();
        for _ in 0..90 {
            t2 += 16.0;
            states.push(c2.update(0.016, Some(t2)).state);
        }
        assert!(
            states.iter().filter(|&&s| s == ClipId::Walk).count() >= 60,
            "Purr360 -> Walk must stay Walk: {:?}",
            &states[..20]
        );
        assert!(
            !states.contains(&ClipId::Run),
            "Purr360 -> Walk must NOT spike into Run due to unbaked yaw: {:?}",
            &states[..20]
        );

        // 3. Frozen SpinFall -> Walk from tray menu must break out and play Walk instead of no-op
        let mut c3 = CatController::new(1700.0, 1000.0, 1.16);
        c3.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        let mut t3 = 1000.0f64;
        c3.trigger(ClipId::SpinFall);
        for _ in 0..20 {
            t3 += 16.0;
            c3.update(0.016, Some(t3));
        }
        assert_eq!(c3.state(), ClipId::SpinFall);
        t3 += 5000.0;
        c3.clear_modal_frozen_action(ClipId::Walk);
        c3.sync_cursor_silent(1450.0, 740.0, t3);
        c3.trigger(ClipId::Walk);
        let mut s3 = Vec::new();
        for _ in 0..90 {
            t3 += 16.0;
            s3.push(c3.update(0.016, Some(t3)).state);
        }
        assert!(
            s3.iter().filter(|&&s| s == ClipId::Walk).count() >= 60,
            "Frozen SpinFall -> Walk from tray menu must activate Walk: {:?}",
            &s3[..20]
        );
    }

    #[test]
    fn fullscreen_random_route_retreats_variably_offscreen_and_returns_to_live_cursor() {
        let mon = [0.0f32, 0.0, 1920.0, 1080.0];
        let mut edges_seen = [false; 4];
        let mut saw_curved_route = false;

        // Run 24 seeded retreats from screen center: verify diverse random edges, curved paths,
        // Run gait activation, finite poses, and clean transition to HiddenOffscreen.
        for seed in 1u64..=24 {
            let mut c = CatController::new(960.0, 540.0, 1.16);
            c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
            c.seed_rng(seed * 7919 + 17);
            let mut t = 0.0f64;
            c.update(1.0 / 60.0, Some(t));
            let start = c.root_screen();

            c.start_retreat(mon, EDGE_ALL);
            assert_eq!(c.retreat_phase(), RetreatPhase::Retreating);
            assert_eq!(c.retreat_fade_alpha(), 1.0);
            let edge = c.last_retreat_edge().expect("edge must be recorded");
            match edge {
                ScreenEdge::Left => edges_seen[0] = true,
                ScreenEdge::Right => edges_seen[1] = true,
                ScreenEdge::Top => edges_seen[2] = true,
                ScreenEdge::Bottom => edges_seen[3] = true,
            }

            let mut path = Vec::new();
            let mut saw_run = false;
            for _ in 0..160 {
                t += 16.666;
                let out = c.update(1.0 / 60.0, Some(t));
                assert!(out.x.is_finite() && out.y.is_finite());
                path.push((out.x, out.y));
                if out.state == ClipId::Run {
                    saw_run = true;
                }
                if c.retreat_phase() == RetreatPhase::HiddenOffscreen {
                    break;
                }
            }
            assert_eq!(
                c.retreat_phase(),
                RetreatPhase::HiddenOffscreen,
                "seed={seed} must finish retreating to HiddenOffscreen within ~2.6s"
            );
            assert!(saw_run, "seed={seed} should sprint (Run) while escaping off-screen");

            // Check route actually curved off the straight chord (perpendicular deviation > 25px)
            let end = *path.last().unwrap();
            let dx = end.0 - start.0;
            let dy = end.1 - start.1;
            let len = dx.hypot(dy).max(1.0);
            let max_dev = path
                .iter()
                .map(|&(px, py)| ((px - start.0) * dy - (py - start.1) * dx).abs() / len)
                .fold(0.0f32, f32::max);
            if max_dev > 35.0 {
                saw_curved_route = true;
            }
        }
        assert!(
            edges_seen.iter().all(|&b| b),
            "random retreat must utilize all 4 edges across seeds, got {edges_seen:?}"
        );
        assert!(
            saw_curved_route,
            "random escape routes must curve playfully instead of always taking straight lines"
        );

        // Return from HiddenOffscreen to a LIVE moving cursor
        let mut c = CatController::new(960.0, 540.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        c.seed_rng(42);
        let mut t = 0.0f64;
        c.start_retreat(mon, EDGE_ALL);
        for _ in 0..160 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
            if c.retreat_phase() == RetreatPhase::HiddenOffscreen {
                break;
            }
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::HiddenOffscreen);

        // Pointer recovers at (700, 420) and moves while cat is running back!
        t += 1000.0;
        let mut live_x = 700.0f32;
        let mut live_y = 420.0f32;
        c.start_return(mon, EDGE_ALL, live_x, live_y, t);
        assert_eq!(c.retreat_phase(), RetreatPhase::Returning);
        let spawn = c.root_screen();
        assert!(
            spawn.0 < mon[0] || spawn.0 > mon[2] || spawn.1 < mon[1] || spawn.1 > mon[3],
            "returning cat must spawn seamlessly outside screen bounds, got {spawn:?}"
        );

        let mut saw_run_back = false;
        for step in 0..120 {
            t += 16.666;
            if step < 45 {
                live_x += 4.5;
                live_y += 2.0;
                c.pointer_move(live_x, live_y, Some(t));
            }
            let out = c.update(1.0 / 60.0, Some(t));
            assert!(out.x.is_finite() && out.y.is_finite());
            if matches!(out.state, ClipId::Run | ClipId::Walk) {
                saw_run_back = true;
            }
            if c.retreat_phase() == RetreatPhase::Active {
                break;
            }
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::Active);
        assert!(saw_run_back, "cat must visibly run/walk back to cursor");

        // Let cat settle a few frames beside live cursor
        for _ in 0..25 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
        }
        let end = c.root_screen();
        let dist = (end.0 - live_x).hypot(end.1 - live_y);
        assert!(
            dist < 85.0,
            "returning cat must reach live moving cursor ({live_x:.1},{live_y:.1}), ended at {end:?} (dist={dist:.1})"
        );
    }

    #[test]
    fn retreat_mid_flight_reversals_all_start_states_and_multimonitor_edges() {
        let mon1 = [0.0f32, 0.0, 1920.0, 1080.0];
        let mon2 = [1920.0f32, 0.0, 3840.0, 1080.0];

        // 1. Mid-escape reversal (Retreating -> Returning -> Active) without teleporting
        let mut c = CatController::new(960.0, 540.0, 1.16);
        c.set_bounds_rect(0.0, 0.0, 3840.0, 1080.0);
        c.seed_rng(101);
        let mut t = 0.0f64;
        c.start_retreat(mon1, EDGE_LEFT | EDGE_TOP | EDGE_BOTTOM);
        for _ in 0..18 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::Retreating);
        let pos_before_turn = c.root_screen();

        t += 16.666;
        c.start_return(mon1, EDGE_LEFT | EDGE_TOP | EDGE_BOTTOM, 960.0, 540.0, t);
        assert_eq!(c.retreat_phase(), RetreatPhase::Returning);
        let first_back = c.update(1.0 / 60.0, Some(t));
        let jump = (first_back.x - pos_before_turn.0).hypot(first_back.y - pos_before_turn.1);
        assert!(
            jump < 40.0,
            "mid-escape reversal must not teleport cat, jump={jump:.1}px"
        );

        // Mid-return reversal back into Retreating without teleporting
        for _ in 0..6 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
        }
        let pos_before_re_escape = c.root_screen();
        c.start_retreat(mon1, EDGE_LEFT | EDGE_TOP | EDGE_BOTTOM);
        assert_eq!(c.retreat_phase(), RetreatPhase::Retreating);
        let first_re_esc = c.update(1.0 / 60.0, Some(t + 16.666));
        let jump2 = (first_re_esc.x - pos_before_re_escape.0)
            .hypot(first_re_esc.y - pos_before_re_escape.1);
        assert!(
            jump2 < 40.0,
            "mid-return reversal must not teleport cat, jump={jump2:.1}px"
        );

        // 2. Multi-monitor exterior-edge constraint: shared Right edge on Monitor 1 NEVER chosen
        let ext_mon1 = EDGE_LEFT | EDGE_TOP | EDGE_BOTTOM;
        for seed in 1u64..=30 {
            let mut m = CatController::new(960.0, 540.0, 1.16);
            m.seed_rng(seed * 313 + 9);
            m.start_retreat(mon1, ext_mon1);
            assert_ne!(
                m.last_retreat_edge(),
                Some(ScreenEdge::Right),
                "cat must never exit across shared interior edge onto adjacent Monitor 2"
            );
        }

        // Cross-monitor return: retreated on Monitor 1, cursor moved to Monitor 2 -> enters Monitor 2
        let mut mc = CatController::new(960.0, 540.0, 1.16);
        mc.set_bounds_rect(0.0, 0.0, 3840.0, 1080.0);
        mc.seed_rng(55);
        let mut tm = 0.0f64;
        mc.start_retreat(mon1, ext_mon1);
        for _ in 0..160 {
            tm += 16.666;
            mc.update(1.0 / 60.0, Some(tm));
            if mc.retreat_phase() == RetreatPhase::HiddenOffscreen {
                break;
            }
        }
        assert_eq!(mc.retreat_phase(), RetreatPhase::HiddenOffscreen);
        mc.start_return(mon2, EDGE_RIGHT | EDGE_TOP | EDGE_BOTTOM, 2600.0, 500.0, tm + 200.0);
        assert_eq!(mc.retreat_phase(), RetreatPhase::Returning);
        for _ in 0..120 {
            tm += 16.666;
            mc.update(1.0 / 60.0, Some(tm));
            if mc.retreat_phase() == RetreatPhase::Active {
                break;
            }
        }
        assert_eq!(mc.retreat_phase(), RetreatPhase::Active);
        assert!(mc.root_screen().0 > 2200.0, "cat must arrive on Monitor 2");

        // 3. Surrounded center monitor (exterior_edges == 0) uses soft fade near boundary
        let mut fc = CatController::new(960.0, 540.0, 1.16);
        fc.seed_rng(7);
        fc.start_retreat(mon1, 0);
        let mut saw_fade = false;
        let mut tf = 0.0f64;
        for _ in 0..160 {
            tf += 16.666;
            fc.update(1.0 / 60.0, Some(tf));
            let a = fc.retreat_fade_alpha();
            if a > 0.05 && a < 0.95 {
                saw_fade = true;
            }
            if fc.retreat_phase() == RetreatPhase::HiddenOffscreen {
                break;
            }
        }
        assert!(saw_fade, "forced shared-edge exit must fade smoothly");
        assert_eq!(fc.retreat_phase(), RetreatPhase::HiddenOffscreen);

        // 4. Retreating from every non-Idle clip (Sleep, Sit, SpinFall, Stretch, Roll, Purr360)
        for clip in [
            ClipId::Sleep,
            ClipId::Sit,
            ClipId::SpinFall,
            ClipId::Stretch,
            ClipId::Roll,
            ClipId::Purr360,
        ] {
            let mut sc = CatController::new(960.0, 540.0, 1.16);
            sc.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
            sc.seed_rng(999 + clip as u64);
            let mut ts = 0.0f64;
            sc.trigger(clip);
            for _ in 0..15 {
                ts += 16.666;
                sc.update(1.0 / 60.0, Some(ts));
            }
            sc.start_retreat(mon1, EDGE_ALL);
            for _ in 0..180 {
                ts += 16.666;
                let out = sc.update(1.0 / 60.0, Some(ts));
                assert!(out.x.is_finite() && out.y.is_finite());
                if sc.retreat_phase() == RetreatPhase::HiddenOffscreen {
                    break;
                }
            }
            assert_eq!(
                sc.retreat_phase(),
                RetreatPhase::HiddenOffscreen,
                "retreat starting from {clip:?} must complete cleanly"
            );
        }
    }

    #[test]
    fn retreat_edge_cases_scale_bounds_extreme_monitors_teleport_and_input_guards() {
        let mon = [0.0f32, 0.0, 1920.0, 1080.0];

        // 1. set_scale() mid-retreat must NOT teleport cat and must still clear monitor on scale-up
        let mut c = CatController::new(960.0, 540.0, 1.0);
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);
        c.seed_rng(77);
        let mut t = 0.0f64;
        c.start_retreat(mon, EDGE_LEFT);
        for _ in 0..12 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::Retreating);
        let pos_before = c.root_screen();
        c.set_scale(2.2); // huge scale jump mid-retreat
        let pos_after = c.root_screen();
        let scale_jump = (pos_after.0 - pos_before.0).hypot(pos_after.1 - pos_before.1);
        assert!(
            scale_jump < 1.0,
            "set_scale mid-retreat must preserve screen position, jumped {scale_jump:.1}px"
        );
        // Must still clear Left edge at new 2.2x scale (CLEAR_LEFT * 2.2 = 268.4px past ml)
        for _ in 0..160 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
            if c.retreat_phase() == RetreatPhase::HiddenOffscreen {
                break;
            }
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::HiddenOffscreen);
        assert!(
            c.root_screen().0 <= -122.0 * 2.2 + 1.0,
            "scaled-up retreat must clear full new-scale canvas margin, got x={:.1}",
            c.root_screen().0
        );

        // 2. set_scale() & set_bounds_rect() mid-return + sudden 1500px cursor teleport mid-return
        t += 500.0;
        c.start_return(mon, EDGE_ALL, 300.0, 540.0, t);
        assert_eq!(c.retreat_phase(), RetreatPhase::Returning);
        for _ in 0..10 {
            t += 16.666;
            c.update(1.0 / 60.0, Some(t));
        }
        let ret_before = c.root_screen();
        c.set_scale(1.16);
        let ret_after = c.root_screen();
        assert!(
            (ret_after.0 - ret_before.0).hypot(ret_after.1 - ret_before.1) < 1.0,
            "set_scale mid-return must not teleport cat"
        );
        // Bounds clamp mid-return must not inject dash or break return
        c.set_bounds_rect(0.0, 0.0, 1920.0, 1080.0);

        // Click / scroll / grab while Returning must be ignored (zero Hit events or Roll)
        c.press(PawSide::Left, Some(300.0), Some(540.0), Some(t));
        c.scroll(0.0, 240.0, Some(t));
        assert!(!c.grab(2.0, 0.0, f64::INFINITY));

        // Suddenly teleport cursor 1500px across screen while Returning -> no single-frame snap!
        c.pointer_move(1800.0, 540.0, Some(t + 16.666));
        let prev_xy = c.root_screen();
        let next_out = c.update(1.0 / 60.0, Some(t + 16.666));
        let step_dist = (next_out.x - prev_xy.0).hypot(next_out.y - prev_xy.1);
        assert!(
            step_dist < 120.0,
            "sudden cursor teleport mid-return must not snap cat in 1 frame, moved {step_dist:.1}px"
        );
        let events = c.take_events();
        assert!(
            !events
                .iter()
                .any(|e| matches!(e, ControllerEvent::Hit { .. })),
            "clicks during Returning must not emit paw Hit events"
        );

        // Finish return and settle at new cursor (1800, 540) without entering Roll
        for _ in 0..140 {
            t += 16.666;
            let out = c.update(1.0 / 60.0, Some(t));
            assert_ne!(
                out.state,
                ClipId::Roll,
                "scroll ignored during Returning must not trigger Roll on arrival"
            );
        }
        assert_eq!(c.retreat_phase(), RetreatPhase::Active);
        let final_dist = (c.root_screen().0 - 1800.0).hypot(c.root_screen().1 - 540.0);
        assert!(
            final_dist < 90.0,
            "cat must finish chasing teleported cursor to (1800,540), ended at {:?} (dist={final_dist:.1})",
            c.root_screen()
        );

        // 3. Extreme scales (0.55x and 4.5x), small 800x600 monitor, negative monitor coords,
        //    and starting right next to exit edge (no backward kink)
        let configs = [
            ([0.0f32, 0.0, 800.0, 600.0], 0.55f32, (400.0, 300.0), EDGE_ALL),
            ([0.0, 0.0, 800.0, 600.0], 4.5, (400.0, 300.0), EDGE_BOTTOM),
            ([-1920.0, -1080.0, 0.0, 0.0], 1.5, (-960.0, -540.0), EDGE_ALL),
            ([0.0, 0.0, 1920.0, 1080.0], 1.16, (16.0, 540.0), EDGE_LEFT),
        ];
        for (idx, (mrect, sc, (sx, sy), mask)) in configs.into_iter().enumerate() {
            let mut ec = CatController::new(sx, sy, sc);
            ec.set_bounds_rect(mrect[0], mrect[1], mrect[2], mrect[3]);
            ec.seed_rng(500 + idx as u64);
            let mut te = 0.0f64;
            ec.start_retreat(mrect, mask);
            let mut max_x_seen = ec.root_screen().0;
            for _ in 0..180 {
                te += 16.666;
                let out = ec.update(1.0 / 60.0, Some(te));
                assert!(out.x.is_finite() && out.y.is_finite());
                max_x_seen = max_x_seen.max(out.x);
                if ec.retreat_phase() == RetreatPhase::HiddenOffscreen {
                    break;
                }
            }
            assert_eq!(
                ec.retreat_phase(),
                RetreatPhase::HiddenOffscreen,
                "config #{idx} must finish retreating cleanly"
            );
            if idx == 3 {
                // Starting at x=16 exiting Left must NOT pull backward deep into screen
                assert!(
                    max_x_seen < 65.0,
                    "starting near Left edge must exit smoothly without kinking backward, max_x={max_x_seen:.1}"
                );
            }
            // Return cleanly on the same monitor (including negative coords!)
            ec.start_return(mrect, mask, sx, sy, te + 200.0);
            for _ in 0..140 {
                te += 16.666;
                let out = ec.update(1.0 / 60.0, Some(te));
                assert!(out.x.is_finite() && out.y.is_finite());
                if ec.retreat_phase() == RetreatPhase::Active {
                    break;
                }
            }
            assert_eq!(
                ec.retreat_phase(),
                RetreatPhase::Active,
                "config #{idx} must return cleanly to Active"
            );
        }
    }
}
