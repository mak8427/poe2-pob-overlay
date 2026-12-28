//! Keep one layer surface for the duration of a drag. Only the texture's
//! allocation changes between frames, never the Wayland buffers or margins.
use super::*;

#[derive(Clone)]
pub(super) struct Preview {
    pub(super) canvas: Overlay,
    picture: Picture,
}

impl Preview {
    pub(super) fn new() -> Self {
        let canvas = Overlay::new();
        canvas.set_visible(false);
        canvas.set_child(Some(&GtkBox::new(Orientation::Vertical, 0)));
        let picture = Picture::new();
        picture.set_can_shrink(true);
        picture.set_keep_aspect_ratio(false);
        canvas.add_overlay(&picture);
        Self { canvas, picture }
    }

    pub(super) fn clear(&self) {
        self.canvas.set_visible(false);
        self.picture.set_paintable(None::<&gdk::Texture>);
    }

    fn capture(&self, win: &ApplicationWindow, card: &GtkBox) -> Option<()> {
        // Snapshot the parent to include the card's CSS padding and border.
        let body = card.parent()?;
        let (w, h) = (body.width(), body.height());
        if w <= 0 || h <= 0 {
            return None;
        }
        let snapshot = gtk4::Snapshot::new();
        let sf = body.scale_factor() as f32;
        snapshot.scale(sf, sf);
        gtk4::WidgetPaintable::new(Some(&body)).snapshot(&snapshot, w as f64, h as f64);
        let viewport = gtk4::graphene::Rect::new(0., 0., w as f32 * sf, h as f32 * sf);
        let texture = win
            .renderer()?
            .render_texture(snapshot.to_node()?, Some(&viewport));
        self.picture.set_paintable(Some(&texture));
        Some(())
    }

    fn place(&self, d: &Drag, size: (i32, i32)) {
        let (left, top) = if d.layer {
            let (x, y) = d.origin_for(size);
            (x - d.canvas_origin.0, y - d.canvas_origin.1)
        } else {
            (0, 0)
        };
        let right = (d.canvas_size.0 - left - size.0).max(0);
        let bottom = (d.canvas_size.1 - top - size.1).max(0);
        self.picture.set_margin_start(left);
        self.picture.set_margin_top(top);
        self.picture.set_margin_end(right);
        self.picture.set_margin_bottom(bottom);
    }
}

/// Disconnects any in-flight `after_paint` resize-pin handler stored on `UiState`.
/// Returns `true` if a pending pin was active and cancelled.
pub(super) fn cancel_pending_resize_pin(st: &mut UiState) -> bool {
    let Some((weak_clock, id)) = st.pending_resize_pin.take() else {
        return false;
    };
    if let Some(clock) = weak_clock.upgrade() {
        clock.disconnect(id);
    }
    true
}

#[derive(Clone, Copy)]
pub(super) struct Drag {
    corner: ResizeCorner,
    mon: MonitorMetrics,
    scale: f64,
    auto: f64,
    origin: (i32, i32),
    size: (i32, i32),
    canvas_origin: (i32, i32),
    canvas_size: (i32, i32),
    pointer: Option<(f64, f64)>,
    pending: Option<(f64, f64)>,
    last_motion: Option<(f64, f64)>,
    active: bool,
    layer: bool,
    move_origin: bool,
    relocate_ticks: u8,
}

impl Drag {
    fn origin_for(&self, size: (i32, i32)) -> (i32, i32) {
        anchored_origin_after_corner_resize(self.corner, self.origin, self.size, size, self.mon)
    }

    fn geometry(&self, (dx, dy): (f64, f64)) -> (f64, i32, i32) {
        compute_corner_resize_preview(
            self.corner,
            self.scale,
            self.auto,
            self.size,
            dx,
            dy,
            self.mon,
        )
    }

    fn delta(
        &self,
        gesture: &GestureDrag,
        model: LayerDragCoordModel,
        fallback: (f64, f64),
    ) -> (f64, f64) {
        // GestureDrag offsets are local to the moving handle. Read the actual
        // event in surface coordinates before GTK reallocates the handles.
        let Some(((sx, sy), (x, y))) = self
            .pointer
            .zip(gesture.current_event().and_then(|e| e.position()))
        else {
            return fallback;
        };
        if self.active && self.layer && model == LayerDragCoordModel::IncrementalLiveSurface {
            (
                x - sx + (self.canvas_origin.0 - self.origin.0) as f64,
                y - sy + (self.canvas_origin.1 - self.origin.1) as f64,
            )
        } else {
            (x - sx, y - sy)
        }
    }
}

pub(super) fn wire(
    handle: &GtkBox,
    corner: ResizeCorner,
    ui: OverlayUi,
    model: LayerDragCoordModel,
) {
    let drag = GestureDrag::new();
    drag.set_button(1);
    let weak = ui.downgrade();
    let begin = weak.clone();
    drag.connect_drag_begin(move |gesture, _, _| {
        let Some(begin) = OverlayUi::upgrade(&begin) else {
            return;
        };
        let (tips, grip) = {
            let mut st = begin.state.borrow_mut();
            if st.resize_drag.is_some() {
                return;
            }
            if let Some(id) = st.hide_timer.take() {
                id.remove();
            }
            cancel_pending_resize_pin(&mut st);
            let size = (st.win.width(), st.win.height());
            let (_, mon) = resolve_active_monitor(&st.win, &st.ui_cfg);
            let layer = gtk4_layer_shell::is_supported() && st.win.is_layer_window();
            let origin = st.allocated_origin(size, mon);
            let mut d = Drag {
                corner,
                mon,
                size,
                origin,
                scale: st.ui_cfg.scale,
                auto: if st.ui_cfg.auto_scale {
                    compute_monitor_auto_scale(mon)
                } else {
                    1.0
                },
                canvas_size: size,
                canvas_origin: origin,
                pointer: gesture.current_event().and_then(|e| e.position()),
                pending: None,
                last_motion: None,
                active: false,
                layer,
                move_origin: layer
                    && (corner.anchors_right_edge()
                        || corner.anchors_bottom_edge()
                        || !st.win.is_anchor(Edge::Top)
                        || !st.win.is_anchor(Edge::Left)),
                relocate_ticks: 0,
            };
            // Reserve only the largest reachable rectangle, not the whole display.
            let (_, w, h) = d.geometry((
                (if corner.anchors_right_edge() { -3. } else { 3. }) * size.0 as f64,
                0.,
            ));
            d.canvas_size = (w.max(size.0), h.max(size.1));
            d.canvas_origin = if layer {
                d.origin_for(d.canvas_size)
            } else {
                origin
            };
            st.resize_drag = Some(d);
            (st.tips.clone(), st.resize_grip.clone())
        };
        tips.set_suppressed(true);
        grip.add_css_class("resizing");
    });
    let update = weak.clone();
    drag.connect_drag_update(move |gesture, dx, dy| {
        let Some(update_ui) = OverlayUi::upgrade(&update) else {
            return;
        };
        let win = {
            let mut st = update_ui.state.borrow_mut();
            let Some(d) = st.resize_drag.as_mut().filter(|d| d.corner == corner) else {
                return;
            };
            // On compositors with IncrementalLiveSurface (Hyprland), drop motion events during
            // the 2 frame-clock ticks while the relocated canvas buffer is committed & configured
            // so pre-relocation pointer coords are never shifted by `(canvas_origin - origin)`.
            if d.relocate_ticks > 0 {
                return;
            }
            let delta = d.delta(gesture, model, (dx, dy));
            if !d.active && delta.0.hypot(delta.1) < 2. && d.pending.is_none() {
                return;
            }
            d.last_motion = Some(delta);
            if d.pending.replace(delta).is_some() {
                return;
            }
            st.win.clone()
        };
        let frame = update.clone();
        win.add_tick_callback(move |win, _| {
            if let Some(frame_ui) = OverlayUi::upgrade(&frame) {
                draw_frame(&frame_ui, win, corner, model);
            }
            glib::ControlFlow::Break
        });
    });
    let end = weak.clone();
    drag.connect_drag_end(move |gesture, dx, dy| {
        if let Some(end_ui) = OverlayUi::upgrade(&end) {
            finish(&end_ui, corner, Some((gesture, model, (dx, dy))));
        }
    });
    drag.connect_cancel(move |_, _| {
        if let Some(cancel_ui) = OverlayUi::upgrade(&weak) {
            finish(&cancel_ui, corner, None);
        }
    });
    handle.add_controller(drag);
}

fn draw_frame(
    ui: &OverlayUi,
    win: &ApplicationWindow,
    corner: ResizeCorner,
    model: LayerDragCoordModel,
) {
    let (d, delta, preview, card, icons) = {
        let mut st = ui.state.borrow_mut();
        let Some(d) = st.resize_drag.as_mut().filter(|d| d.corner == corner) else {
            return;
        };
        let Some(delta) = d.pending.take() else {
            return;
        };
        (
            *d,
            delta,
            st.resize_preview.clone(),
            st.card.clone(),
            st.corner_icons.clone(),
        )
    };
    let (_, w, h) = d.geometry(delta);
    if !d.active {
        if preview.capture(win, &card).is_none() {
            return;
        }
        let need_relocate_gate = d.layer
            && model == LayerDragCoordModel::IncrementalLiveSurface
            && d.canvas_origin != d.origin;
        if let Some(current) = ui.state.borrow_mut().resize_drag.as_mut() {
            current.active = true;
            if need_relocate_gate {
                current.relocate_ticks = 2;
            }
        }
        if need_relocate_gate {
            let weak_state = Rc::downgrade(&ui.state);
            win.add_tick_callback(move |_, _| {
                let Some(state) = weak_state.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                let Ok(mut st) = state.try_borrow_mut() else {
                    return glib::ControlFlow::Continue;
                };
                let Some(cur) = st.resize_drag.as_mut().filter(|d| d.corner == corner) else {
                    return glib::ControlFlow::Break;
                };
                if cur.relocate_ticks > 1 {
                    cur.relocate_ticks -= 1;
                    glib::ControlFlow::Continue
                } else {
                    cur.relocate_ticks = 0;
                    glib::ControlFlow::Break
                }
            });
        }
        if let Some(icons) = icons {
            for icon in icons {
                icon.set_visible(false);
            }
        }
        preview
            .canvas
            .set_size_request(d.canvas_size.0, d.canvas_size.1);
        card.set_visible(false);
        preview.canvas.set_visible(true);
        if gtk4_layer_shell::is_supported() && win.is_layer_window() {
            win.set_default_size(d.canvas_size.0, d.canvas_size.1);
            set_layer_anchor_if_changed(win, Edge::Bottom, false);
            set_layer_anchor_if_changed(win, Edge::Right, false);
            set_layer_anchor_if_changed(win, Edge::Top, true);
            set_layer_anchor_if_changed(win, Edge::Left, true);
            set_layer_margin_if_changed(win, Edge::Bottom, 0);
            set_layer_margin_if_changed(win, Edge::Right, 0);
            set_layer_margin_if_changed(win, Edge::Left, d.canvas_origin.0);
            set_layer_margin_if_changed(win, Edge::Top, d.canvas_origin.1);
        }
    }
    preview.place(&d, (w, h));
}

fn finish(
    ui: &OverlayUi,
    corner: ResizeCorner,
    release: Option<(&GestureDrag, LayerDragCoordModel, (f64, f64))>,
) {
    let (d, win, card, preview, icons, grip, tips, tx) = {
        let mut st = ui.state.borrow_mut();
        let Some(d) = st.resize_drag.take_if(|d| d.corner == corner) else {
            return;
        };
        (
            d,
            st.win.clone(),
            st.card.clone(),
            st.resize_preview.clone(),
            st.corner_icons.clone(),
            st.resize_grip.clone(),
            st.tips.clone(),
            st.action_tx.clone(),
        )
    };
    // A button release may be relative to the relocated canvas. Use the last
    // motion, including any update still waiting for its frame-clock tick.
    let delta = release.map(|(gesture, model, offset)| {
        d.last_motion
            .unwrap_or_else(|| d.delta(gesture, model, offset))
    });
    if d.active {
        preview.clear();
        card.set_visible(true);
        if let Some(icons) = icons {
            for icon in icons {
                icon.set_visible(true);
            }
        }
    }
    grip.remove_css_class("resizing");
    tips.set_suppressed(false);
    // The release can arrive before the last scheduled frame, even on a short drag.
    let (lo, hi) = user_scale_bounds_for_auto(d.auto);
    let start_scale = (UiConfig::clamp_scale(d.scale).clamp(lo, hi) * 100.).round() / 100.;
    if let Some(delta) = delta.filter(|(x, y)| d.active || x.hypot(*y) >= 2.) {
        let (scale, w, h) = d.geometry(delta);
        let scale = (scale * 100.).round() / 100.;
        if (scale - start_scale).abs() < 0.005 {
            // Drag returned to starting scale (or pushed against clamp): keep dock intact.
            if d.active {
                ui.apply_scale_and_layout(false, false);
            }
        } else {
            if let Some(id) = ui.state.borrow_mut().scale_persist_timer.take() {
                id.remove();
            }
            ui.apply_user_scale_and_pos_live(
                scale,
                d.move_origin.then(|| d.origin_for((w, h))),
                true,
            );
            let _ = tx.send(UiAction::SetScale(scale));
            if d.move_origin {
                pin_until_allocated(ui, &win, d, (w, h));
            }
        }
    } else if d.active {
        ui.apply_scale_and_layout(false, false);
    }
    ui.reset_hide_timer();
}

// Anchor the opposite edges in the compositor while GTK lays out the new
// fonts and wrapped text. The natural requisition can be much wider than
// the actual window. Convert back to saved top-left coordinates after paint.
fn pin_until_allocated(ui: &OverlayUi, win: &ApplicationWindow, d: Drag, preview: (i32, i32)) {
    cancel_pending_resize_pin(&mut ui.state.borrow_mut());
    let (x, y) = d.origin_for(preview);
    let Some(clock) = win.frame_clock() else {
        let _ = ui
            .state
            .borrow()
            .action_tx
            .send(UiAction::SetPosition { x, y });
        return;
    };
    let right = d.corner.anchors_right_edge();
    let bottom = d.corner.anchors_bottom_edge();
    set_layer_anchor_if_changed(win, Edge::Left, !right);
    set_layer_anchor_if_changed(win, Edge::Right, right);
    set_layer_anchor_if_changed(win, Edge::Top, !bottom);
    set_layer_anchor_if_changed(win, Edge::Bottom, bottom);
    set_layer_margin_if_changed(win, Edge::Left, if right { 0 } else { x });
    set_layer_margin_if_changed(win, Edge::Top, if bottom { 0 } else { y });
    set_layer_margin_if_changed(
        win,
        Edge::Right,
        if right {
            d.mon.width - x - preview.0
        } else {
            0
        },
    );
    set_layer_margin_if_changed(
        win,
        Edge::Bottom,
        if bottom {
            d.mon.height - y - preview.1
        } else {
            0
        },
    );

    let weak = Rc::downgrade(&ui.state);
    let id = clock.connect_after_paint(move |_clock| {
        let Some(state) = weak.upgrade() else { return };
        let (win, tx, x, y) = {
            let mut st = state.borrow_mut();
            cancel_pending_resize_pin(&mut st);
            if st.resize_drag.is_some() || st.dragging || !st.win.is_mapped() {
                return;
            }
            let (x, y) = d.origin_for((st.win.width(), st.win.height()));
            st.hud_origin.set((x, y));
            st.ui_cfg.pos_x = Some(x);
            st.ui_cfg.pos_y = Some(y);
            (st.win.clone(), st.action_tx.clone(), x, y)
        };
        set_layer_anchor_if_changed(&win, Edge::Right, false);
        set_layer_anchor_if_changed(&win, Edge::Bottom, false);
        set_layer_anchor_if_changed(&win, Edge::Left, true);
        set_layer_anchor_if_changed(&win, Edge::Top, true);
        set_layer_margin_if_changed(&win, Edge::Right, 0);
        set_layer_margin_if_changed(&win, Edge::Bottom, 0);
        set_layer_margin_if_changed(&win, Edge::Left, x);
        set_layer_margin_if_changed(&win, Edge::Top, y);
        let _ = tx.send(UiAction::SetPosition { x, y });
    });
    ui.state.borrow_mut().pending_resize_pin = Some((clock.downgrade(), id));
    win.queue_draw();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a GTK display"]
    fn preview_shrinks_without_leaving_pixels_or_resizing_surface() {
        gtk4::init().unwrap();
        let app = Application::builder()
            .flags(gtk4::gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(None::<&gtk4::gio::Cancellable>).unwrap();
        let win = ApplicationWindow::builder()
            .application(&app)
            .decorated(false)
            .resizable(false)
            .build();
        if gtk4_layer_shell::is_supported() {
            win.init_layer_shell();
            win.set_layer(Layer::Overlay);
            win.set_keyboard_mode(KeyboardMode::None);
            win.set_exclusive_zone(-1);
            win.set_anchor(Edge::Left, true);
            win.set_anchor(Edge::Top, true);
        }
        let body = GtkBox::new(Orientation::Vertical, 0);
        let card = GtkBox::new(Orientation::Vertical, 0);
        card.set_size_request(320, 180);
        let css = CssProvider::new();
        css.load_from_data(
            "window { background: transparent; } .test-card {background: rgba(32,64,96,0.7);}",
        );
        gtk4::style_context_add_provider_for_display(
            &WidgetExt::display(&win),
            &css,
            gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        card.add_css_class("test-card");
        body.append(&card);
        let preview = Preview::new();
        body.append(&preview.canvas);
        win.set_child(Some(&body));
        win.set_visible(true);
        let settle = || {
            let loop_ = glib::MainLoop::new(None, false);
            let stop = loop_.clone();
            glib::timeout_add_local_once(std::time::Duration::from_millis(100), move || {
                stop.quit()
            });
            loop_.run();
        };
        settle();
        preview.capture(&win, &card).unwrap();
        let mut d = Drag {
            corner: ResizeCorner::BottomRight,
            mon: MonitorMetrics::default(),
            size: (320, 180),
            origin: (0, 0),
            canvas_size: (640, 360),
            canvas_origin: (0, 0),
            scale: 1.,
            auto: 1.,
            pointer: None,
            pending: None,
            last_motion: None,
            active: true,
            layer: true,
            move_origin: false,
            relocate_ticks: 0,
        };
        preview.canvas.set_size_request(640, 360);
        card.set_visible(false);
        preview.canvas.set_visible(true);
        win.set_default_size(640, 360);
        for corner in [
            ResizeCorner::BottomRight,
            ResizeCorner::TopLeft,
            ResizeCorner::BottomLeft,
            ResizeCorner::TopRight,
        ] {
            d.corner = corner;
            d.origin = (
                if corner.anchors_right_edge() { 320 } else { 0 },
                if corner.anchors_bottom_edge() { 180 } else { 0 },
            );
            for (w, h) in [(640, 360), (320, 180)] {
                preview.place(&d, (w, h));
                settle();
                assert_eq!((win.width(), win.height()), (640, 360));
                assert_eq!((preview.picture.width(), preview.picture.height()), (w, h));
                let snap = gtk4::Snapshot::new();
                gtk4::WidgetPaintable::new(Some(&preview.canvas)).snapshot(&snap, 640., 360.);
                let mut surface =
                    gtk4::cairo::ImageSurface::create(gtk4::cairo::Format::ARgb32, 640, 360)
                        .unwrap();
                snap.to_node()
                    .unwrap()
                    .draw(&gtk4::cairo::Context::new(&surface).unwrap());
                let pixels = surface.data().unwrap();
                let alpha = |x: usize, y: usize| {
                    u32::from_ne_bytes(pixels[(640 * y + x) * 4..][..4].try_into().unwrap()) >> 24
                };
                for (x, y) in [(80, 90), (560, 90), (80, 270), (560, 270)] {
                    let inside = w == 640
                        || (x > 320) == corner.anchors_right_edge()
                            && (y > 180) == corner.anchors_bottom_edge();
                    if inside {
                        assert!((170..=185).contains(&alpha(x, y)));
                    } else {
                        assert_eq!(alpha(x, y), 0);
                    }
                }
            }
        }
        preview.clear();
        card.set_visible(true);
        win.set_default_size(320, 0);
        settle();
        assert_eq!((win.width(), win.height()), (320, 180));
        assert!(preview.picture.paintable().is_none());
        win.close();

        if gtk4_layer_shell::is_supported() {
            check_corner_release(&app, settle);
            super::super::tests::check_drag_and_focus(&app, settle);
        }
    }

    fn check_corner_release(app: &Application, settle: impl Fn()) {
        let (tx, rx) = mpsc::channel();
        let cfg = UiConfig {
            pos_x: Some(200),
            pos_y: Some(150),
            auto_scale: true,
            scale: 1.24,
            width: 510,
            ..Default::default()
        };
        let ui = OverlayUi::build(
            app,
            &cfg,
            tx,
            crate::runtime::DaemonGenerations::default(),
            crate::focus_watch::FocusTracker::new(),
            crate::ui::CdnWarmState::new(),
        );
        let win = ui.state.borrow().win.clone();
        win.set_visible(true);
        settle();
        for corner in [
            ResizeCorner::TopLeft,
            ResizeCorner::BottomLeft,
            ResizeCorner::TopRight,
            ResizeCorner::BottomRight,
        ] {
            let right = corner.anchors_right_edge();
            let bottom = corner.anchors_bottom_edge();
            let opposite = || {
                (
                    win.margin(Edge::Left) + if right { win.width() } else { 0 },
                    win.margin(Edge::Top) + if bottom { win.height() } else { 0 },
                )
            };
            let start = opposite();
            let initial_scale = ui.state.borrow().ui_cfg.scale;
            // Exercise the real corner hit targets, including their CSS and controllers.
            let x = if right { 2. } else { (win.width() - 3) as f64 };
            let y = if bottom {
                2.
            } else {
                (win.height() - 3) as f64
            };
            let handle = win.pick(x, y, gtk4::PickFlags::DEFAULT).unwrap();
            assert!(handle.has_css_class("corner-resize-handle"));
            let gesture = handle
                .observe_controllers()
                .iter::<glib::Object>()
                .filter_map(|obj| obj.ok()?.downcast::<GestureDrag>().ok())
                .next()
                .unwrap();
            gesture.emit_by_name::<()>("drag-begin", &[&0f64, &0f64]);
            gesture.emit_by_name::<()>("drag-update", &[&40f64, &20f64]);
            settle();
            assert!(ui.state.borrow().resize_drag.unwrap().active);
            // The release coordinates can refer to the canvas after relocation.
            gesture.emit_by_name::<()>("drag-end", &[&400f64, &300f64]);
            settle();
            assert!(win.is_anchor(Edge::Left) && win.is_anchor(Edge::Top));
            assert_eq!(opposite(), start, "{corner:?}");
            let scale = ui.state.borrow().ui_cfg.scale;
            assert_ne!(scale, initial_scale);
            let actions: Vec<_> = rx.try_iter().collect();
            assert!(
                actions
                    .iter()
                    .any(|a| matches!(a, UiAction::SetScale(v) if *v == scale))
            );
            if right || bottom {
                let pos = (win.margin(Edge::Left), win.margin(Edge::Top));
                assert!(
                    actions
                        .iter()
                        .any(|a| matches!(a, UiAction::SetPosition { x, y } if (*x, *y) == pos))
                );
            }
        }
        ui.hide();
    }
}
