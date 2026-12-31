mod ui_tests {
    use super::super::*;
    use crate::dock::{StudioPane, float_pane};

    fn test_fixture() -> (StudioConfig, UndoStack<StudioConfig>, StudioUiState, AudioEngine) {
        let cfg = StudioConfig::default_studio(r"\\.\DISPLAY1", "Monitor 1 (1920x1080)");
        let hist = UndoStack::new(32);
        let ui_state = StudioUiState::from_config(&cfg);
        let audio = AudioEngine::start(vec![]);
        (cfg, hist, ui_state, audio)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_frame_with_stats(
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
        ui_state: &mut StudioUiState,
        cfg: &mut StudioConfig,
        hist: &mut UndoStack<StudioConfig>,
        audio: &AudioEngine,
        rec_stats: &RecordingStats,
        stream_stats: &StreamStats,
    ) {
        let raw_input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, size)),
            events,
            ..Default::default()
        };
        let layer_sizes = HashMap::new();
        let offline_layers = HashSet::new();
        let telem = EngineTelemetry {
            gpu_name: "Test GPU".to_string(),
            compositor_fps: 60.0,
            ..Default::default()
        };
        let replay_stats = ReplayBufferStats::default();
        let mut chat = zlive_chat::ChatManager::new();
        let mut out = ctx.run_ui(raw_input, |ui| {
            let _ = ui_state.render(
                ui,
                cfg,
                hist,
                &[],
                &[],
                &[],
                &[],
                &layer_sizes,
                &offline_layers,
                audio,
                &[],
                &[],
                rec_stats,
                &replay_stats,
                stream_stats,
                &telem,
                &mut chat,
            );
        });
        out.textures_delta.clear();
    }

    fn run_frame(
        ctx: &egui::Context,
        size: Vec2,
        events: Vec<egui::Event>,
        ui_state: &mut StudioUiState,
        cfg: &mut StudioConfig,
        hist: &mut UndoStack<StudioConfig>,
        audio: &AudioEngine,
    ) {
        run_frame_with_stats(
            ctx,
            size,
            events,
            ui_state,
            cfg,
            hist,
            audio,
            &RecordingStats::default(),
            &StreamStats::default(),
        );
    }

    fn ptr_move(pos: egui::Pos2) -> egui::Event {
        egui::Event::PointerMoved(pos)
    }

    fn ptr_btn(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    #[test]
    fn dock_separator_drag_resizes_scenes_and_viewport() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1600.0, 900.0);

        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        let scenes_before = ui_state.last_pane_rects[&StudioPane::Scenes];
        let vp_before = ui_state.last_pane_rects[&StudioPane::Viewport];
        let sep_x = (scenes_before.right() + vp_before.left()) * 0.5;
        let sep_y = scenes_before.center().y;

        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(egui::pos2(sep_x, sep_y), true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x + 60.0, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(egui::pos2(sep_x + 120.0, sep_y))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(egui::pos2(sep_x + 120.0, sep_y), false)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);

        let scenes_after = ui_state.last_pane_rects[&StudioPane::Scenes];
        let vp_after = ui_state.last_pane_rects[&StudioPane::Viewport];
        assert!(
            scenes_after.width() > scenes_before.width() + 80.0,
            "Scenes pane must grow when dragging separator right (before={}, after={})",
            scenes_before.width(),
            scenes_after.width()
        );
        assert!(
            vp_after.width() < vp_before.width() - 80.0,
            "Viewport pane must shrink when dragging separator right (before={}, after={})",
            vp_before.width(),
            vp_after.width()
        );
    }

    #[test]
    fn dock_panel_can_undock_float_and_move_as_window() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1600.0, 900.0);

        for _ in 0..2 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        let start_rect = Rect::from_min_size(egui::pos2(220.0, 140.0), Vec2::new(280.0, 240.0));
        float_pane(&mut ui_state.dock_state, StudioPane::Scenes, start_rect);
        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }
        assert_eq!(
            ui_state.dock_state.surfaces_count(),
            2,
            "Undocked panel must create a floating window surface"
        );
        let scenes_before = ui_state.last_pane_rects[&StudioPane::Scenes];
        let grab = egui::pos2(scenes_before.center().x, scenes_before.top() - 12.0);

        run_frame(&ctx, size, vec![ptr_move(grab)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(grab, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(grab + Vec2::new(90.0, 55.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(grab + Vec2::new(180.0, 110.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(grab + Vec2::new(180.0, 110.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);

        let scenes_after = ui_state.last_pane_rects[&StudioPane::Scenes];
        let dx = scenes_after.min.x - scenes_before.min.x;
        let dy = scenes_after.min.y - scenes_before.min.y;
        assert!(
            dx > 100.0 && dy > 60.0,
            "Floating window must move when dragging its titlebar (dx={dx}, dy={dy})"
        );
    }

    #[test]
    fn dock_layout_persists_to_json_and_resets_cleanly() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1600.0, 900.0);

        float_pane(
            &mut ui_state.dock_state,
            StudioPane::Destinations,
            Rect::from_min_size(egui::pos2(360.0, 200.0), Vec2::new(300.0, 240.0)),
        );
        ui_state.dock_layout_dirty = true;
        cfg.dock_locked = true;
        run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        assert!(cfg.dock_layout.is_some(), "dock_layout JSON must be saved");

        let json = serde_json::to_string(&cfg).expect("serialize StudioConfig");
        let loaded: StudioConfig = serde_json::from_str(&json).expect("deserialize StudioConfig");
        assert!(loaded.dock_locked, "dock_locked must roundtrip");

        let mut restored_ui = StudioUiState::from_config(&loaded);
        assert_eq!(restored_ui.dock_state.surfaces_count(), 2);

        restored_ui.audio_mixer_vertical = false;
        restored_ui.reset_dock_layout();
        assert_eq!(restored_ui.dock_state.surfaces_count(), 1);
        assert!(
            restored_ui.audio_mixer_vertical,
            "reset_dock_layout must restore vertical console mode for AudioMixer"
        );
        run_frame(&ctx, size, vec![], &mut restored_ui, &mut cfg, &mut hist, &audio);
        let mixer_r = restored_ui
            .last_pane_rects
            .get(&StudioPane::AudioMixer)
            .copied()
            .expect("AudioMixer rect after reset");
        assert!(
            mixer_r.height() >= 250.0,
            "AudioMixer must have full vertical height after reset: {mixer_r:?}"
        );
        for pane in [
            StudioPane::Viewport,
            StudioPane::Scenes,
            StudioPane::Sources,
            StudioPane::AudioMixer,
            StudioPane::Destinations,
            StudioPane::ControlRoom,
        ] {
            assert!(
                restored_ui.dock_state.find_tab(&pane).is_some(),
                "pane {pane:?} missing after reset"
            );
        }
        assert!(
            restored_ui.dock_state.find_tab(&StudioPane::Inspector).is_none(),
            "Inspector should not be a fixed dock pane after reset"
        );
    }

    #[test]
    fn canvas_layer_drag_and_edge_handle_resize_work() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1600.0, 900.0);
        cfg.viewport_mode = ViewportMode::HorizontalOnly;

        let display_id = cfg
            .active_scene()
            .unwrap()
            .layers
            .last()
            .unwrap()
            .id
            .clone();
        ui_state.active_canvas = CanvasKind::Horizontal;
        ui_state.selected_layer_id = Some(display_id.clone());

        for _ in 0..3 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }

        // Read the exact rendered screen rect from CanvasInteractionState directly!
        let canvas_rect = ui_state.canvas_interaction.last_canvas_rects[&CanvasKind::Horizontal];

        let corner = canvas_rect.right_bottom();
        run_frame(&ctx, size, vec![ptr_move(corner)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(corner, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(corner - Vec2::new(60.0, 34.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(corner - Vec2::new(120.0, 68.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(corner - Vec2::new(120.0, 68.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);

        let after_resize = cfg.active_scene().unwrap().layer(&display_id).unwrap().horizontal.clone();
        assert!(
            after_resize.width < 1920.0 && after_resize.height < 1080.0,
            "Bottom-right edge handle must resize full-canvas layer (got {}x{})",
            after_resize.width,
            after_resize.height
        );
        assert!(hist.can_undo(), "Resize must record an Undo snapshot");

        let layer_center = egui::pos2(
            canvas_rect.left()
                + ((after_resize.x + after_resize.width * 0.5) / 1920.0) * canvas_rect.width(),
            canvas_rect.top()
                + ((after_resize.y + after_resize.height * 0.5) / 1080.0) * canvas_rect.height(),
        );
        let x0 = after_resize.x;
        let y0 = after_resize.y;
        run_frame(&ctx, size, vec![ptr_move(layer_center)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(layer_center, true)], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(layer_center + Vec2::new(40.0, 25.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_move(layer_center + Vec2::new(80.0, 50.0))], &mut ui_state, &mut cfg, &mut hist, &audio);
        run_frame(&ctx, size, vec![ptr_btn(layer_center + Vec2::new(80.0, 50.0), false)], &mut ui_state, &mut cfg, &mut hist, &audio);

        let after_move = cfg.active_scene().unwrap().layer(&display_id).unwrap().horizontal.clone();
        assert!(
            after_move.x > x0 + 50.0 && after_move.y > y0 + 30.0,
            "Dragging layer center must move it (before=({x0},{y0}), after=({},{}))",
            after_move.x,
            after_move.y
        );
    }

    #[test]
    fn all_default_docks_fit_inside_viewport_without_overflow() {
        for (w, h) in [(1440.0, 860.0), (1920.0, 1080.0)] {
            let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
            let ctx = egui::Context::default();
            theme::apply_studio_theme(&ctx);
            let size = Vec2::new(w, h);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

            for _ in 0..3 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }

            for pane in [
                StudioPane::Viewport,
                StudioPane::Scenes,
                StudioPane::Sources,
                StudioPane::AudioMixer,
                StudioPane::Destinations,
                StudioPane::ControlRoom,
            ] {
                let r = ui_state
                    .last_pane_rects
                    .get(&pane)
                    .copied()
                    .unwrap_or_else(|| panic!("pane {pane:?} not rendered at {w}x{h}"));
                assert!(
                    r.width() >= 180.0 && r.height() >= 120.0,
                    "pane {pane:?} too small at {w}x{h}: {r:?}"
                );
                assert!(
                    r.left() >= screen.left() - 2.0
                        && r.top() >= screen.top() - 2.0
                        && r.right() <= screen.right() + 2.0
                        && r.bottom() <= screen.bottom() + 2.0,
                    "pane {pane:?} overflows screen {screen:?}: {r:?}"
                );
            }
        }
    }

    #[test]
    fn settings_modal_tabs_switch_cleanly_and_fit_without_clipping() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

        ui_state.show_settings = true;
        for tab in SettingsTab::ALL {
            ui_state.settings_tab = tab;
            for _ in 0..2 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }
            let mr = ui_state
                .last_settings_modal_rect
                .expect("Settings modal rect must be recorded");
            assert!(
                mr.left() >= screen.left()
                    && mr.top() >= screen.top()
                    && mr.right() <= screen.right()
                    && mr.bottom() <= screen.bottom(),
                "Settings tab {tab:?} overflows viewport {screen:?}: {mr:?}"
            );
            assert!(
                mr.height() <= 560.0,
                "Settings tab {tab:?} unexpectedly tall ({:.1} px)",
                mr.height()
            );
        }
    }

    #[test]
    fn live_and_recording_states_render_within_bounds() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);
        let screen = Rect::from_min_size(egui::Pos2::ZERO, size);

        let rec = RecordingStats {
            active: true,
            elapsed_secs: 862.0,
            bytes_written: 883_425_280,
            video_frames: 51_720,
            ..Default::default()
        };
        let mut dests = Vec::new();
        for (i, d) in cfg.destinations.iter_mut().enumerate() {
            if i < 2 {
                d.enabled = true;
                d.stream_key = "test_key".to_string();
                dests.push(zlive_stream::DestinationRuntimeStats {
                    id: d.id.clone(),
                    name: d.name.clone(),
                    canvas: d.canvas,
                    state: DestinationConnectionState::Live,
                    bitrate_kbps: if i == 0 { 6000 } else { 4500 },
                    dropped_frames: 0,
                    rtt_ms: if i == 0 { 24 } else { 31 },
                    queued_video_frames: 0,
                    uptime_secs: 862.0,
                    reconnect_attempts: 0,
                    next_retry_secs: 0.0,
                    last_error: None,
                });
            }
        }
        let stream = StreamStats {
            active: true,
            elapsed_secs: 862.0,
            live_count: 2,
            total_count: 2,
            total_kbps: 10500,
            total_dropped_frames: 0,
            max_rtt_ms: 31,
            max_queued_video_frames: 0,
            destinations: dests,
        };

        for _ in 0..3 {
            run_frame_with_stats(
                &ctx,
                size,
                vec![],
                &mut ui_state,
                &mut cfg,
                &mut hist,
                &audio,
                &rec,
                &stream,
            );
        }

        // All docked panes stay within screen bounds in LIVE+REC.
        for pane in [
            StudioPane::Viewport,
            StudioPane::Scenes,
            StudioPane::Sources,
            StudioPane::AudioMixer,
            StudioPane::Destinations,
            StudioPane::ControlRoom,
        ] {
            let r = ui_state.last_pane_rects[&pane];
            assert!(
                r.right() <= screen.right() + 2.0 && r.bottom() <= screen.bottom() + 2.0,
                "Active LIVE+REC pane {pane:?} overflows {screen:?}: {r:?}"
            );
        }
    }

    #[test]
    fn audio_mixer_vertical_mode_renders_cleanly_within_bounds() {
        for (w, h) in [(1440.0, 860.0), (1600.0, 900.0)] {
            let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
            let ctx = egui::Context::default();
            theme::apply_studio_theme(&ctx);
            let size = Vec2::new(w, h);
            let screen = Rect::from_min_size(egui::Pos2::ZERO, size);
            ui_state.audio_mixer_vertical = true;

            for _ in 0..3 {
                run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
            }
            let r = ui_state.last_pane_rects[&StudioPane::AudioMixer];
            assert!(
                r.width() >= 200.0 && r.height() >= 140.0,
                "Vertical AudioMixer too small at {w}x{h}: {r:?}"
            );
            assert!(
                r.right() <= screen.right() + 2.0 && r.bottom() <= screen.bottom() + 2.0,
                "Vertical AudioMixer overflows {screen:?}: {r:?}"
            );
            assert!(
                !ui_state.last_audio_strip_rects.is_empty(),
                "Vertical AudioMixer must record strip rects at {w}x{h}"
            );
            for (i, sr) in ui_state.last_audio_strip_rects.iter().enumerate() {
                assert!(
                    sr.bottom() <= r.bottom() + 1.0,
                    "Vertical strip {i} overflows bottom of AudioMixer ({r:?}) at {w}x{h}: {sr:?}"
                );
            }
        }
    }

    #[test]
    fn contextual_inspector_prevents_viewport_layout_shift() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);

        for _ in 0..2 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }
        let vp_closed = ui_state.last_pane_rects[&StudioPane::Viewport];
        assert!(ui_state.dock_state.find_tab(&StudioPane::Inspector).is_none());

        let layer_id = cfg
            .active_scene()
            .unwrap()
            .layers
            .last()
            .unwrap()
            .id
            .clone();
        ui_state.selected_layer_id = Some(layer_id);
        ui_state.inspector_open = true;
        for _ in 0..2 {
            run_frame(&ctx, size, vec![], &mut ui_state, &mut cfg, &mut hist, &audio);
        }
        let vp_open = ui_state.last_pane_rects[&StudioPane::Viewport];
        let insp_open = ui_state.last_pane_rects[&StudioPane::Inspector];
        assert!(
            vp_open.width() < vp_closed.width() - 100.0 && insp_open.right() <= size.x + 1.0,
            "Right sidebar Inspector should reserve right space cleanly: vp={vp_open:?}, insp={insp_open:?}"
        );
    }

    #[test]
    fn keyboard_nudge_undo_escape_and_delete_toast_work() {
        let (mut cfg, mut hist, mut ui_state, audio) = test_fixture();
        let ctx = egui::Context::default();
        theme::apply_studio_theme(&ctx);
        let size = Vec2::new(1440.0, 860.0);

        let layer_id = cfg
            .active_scene()
            .unwrap()
            .layers
            .last()
            .unwrap()
            .id
            .clone();
        ui_state.selected_layer_id = Some(layer_id.clone());
        let orig_x = cfg
            .active_scene()
            .unwrap()
            .layer(&layer_id)
            .unwrap()
            .horizontal
            .x;

        let key_evt = |key: egui::Key, modifiers: egui::Modifiers| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };
        // Nudge right by +10 px (Shift+ArrowRight)
        run_frame(
            &ctx,
            size,
            vec![key_evt(egui::Key::ArrowRight, egui::Modifiers::SHIFT)],
            &mut ui_state,
            &mut cfg,
            &mut hist,
            &audio,
        );
        let nudged_x = cfg
            .active_scene()
            .unwrap()
            .layer(&layer_id)
            .unwrap()
            .horizontal
            .x;
        assert_eq!(nudged_x, orig_x + 10.0, "expected +10 px nudge (orig={orig_x})");
        assert!(hist.can_undo(), "Nudging must record an undo snapshot");

        // Ctrl+Z undoes the nudge
        run_frame(
            &ctx,
            size,
            vec![key_evt(egui::Key::Z, egui::Modifiers::CTRL)],
            &mut ui_state,
            &mut cfg,
            &mut hist,
            &audio,
        );
        let undone_x = cfg
            .active_scene()
            .unwrap()
            .layer(&layer_id)
            .unwrap()
            .horizontal
            .x;
        assert!((undone_x - orig_x).abs() < 0.01);

        // Delete removes layer and queues an Undo-capable floating toast
        let before_count = cfg.active_scene().unwrap().layers.len();
        run_frame(
            &ctx,
            size,
            vec![key_evt(egui::Key::Delete, egui::Modifiers::NONE)],
            &mut ui_state,
            &mut cfg,
            &mut hist,
            &audio,
        );
        assert_eq!(cfg.active_scene().unwrap().layers.len(), before_count - 1);
        assert!(ui_state.selected_layer_id.is_none());
        assert!(
            ui_state.toasts.iter().any(|t| t.allow_undo),
            "Deleting a layer must show an Undo toast"
        );

        // Escape clears selection cleanly
        let remaining_id = cfg.active_scene().unwrap().layers[0].id.clone();
        ui_state.selected_layer_id = Some(remaining_id);
        run_frame(
            &ctx,
            size,
            vec![key_evt(egui::Key::Escape, egui::Modifiers::NONE)],
            &mut ui_state,
            &mut cfg,
            &mut hist,
            &audio,
        );
        assert!(ui_state.selected_layer_id.is_none());
    }
}
