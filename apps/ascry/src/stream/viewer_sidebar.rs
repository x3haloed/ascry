//! Right-hand viewer sidebar: live RTS minimap with draggable view box + zoom controls.

use winit::event::WindowEvent;
use winit::window::Window;

use super::viewer_gpu::{
    EguiOverlay, LensProjection, LensState, MAX_ZOOM, MIN_ZOOM, PixelRect, UvRect,
};

pub(super) const SIDEBAR_WIDTH_LOGICAL: f32 = 264.0;
const SIDEBAR_PADDING: f32 = 14.0;
const SIDEBAR_BG: egui::Color32 = egui::Color32::from_rgb(24, 25, 30);
const SIDEBAR_DIVIDER: egui::Color32 = egui::Color32::from_rgb(50, 54, 64);
const MINIMAP_BORDER: egui::Color32 = egui::Color32::from_rgb(72, 78, 92);
const VIEWBOX_SCRIM: egui::Color32 = egui::Color32::from_rgba_premultiplied(0, 0, 0, 128);
const VIEWBOX_STROKE_ACTIVE: egui::Color32 = egui::Color32::from_rgb(104, 186, 255);
const VIEWBOX_STROKE_FIT: egui::Color32 = egui::Color32::from_rgb(148, 158, 176);

pub(super) struct SidebarFrame {
    pub textures_delta: egui::TexturesDelta,
    pub paint_jobs: Vec<egui::ClippedPrimitive>,
    pub screen_descriptor: egui_wgpu::ScreenDescriptor,
    pub minimap_rect_px: Option<PixelRect>,
    pub lens_changed: bool,
    pub send_ctrl_alt_del: bool,
}

impl SidebarFrame {
    pub fn as_overlay(&self) -> EguiOverlay<'_> {
        EguiOverlay {
            textures_delta: &self.textures_delta,
            paint_jobs: &self.paint_jobs,
            screen_descriptor: &self.screen_descriptor,
            minimap_rect_px: self.minimap_rect_px,
        }
    }
}

pub(super) struct ViewerSidebar {
    context: egui::Context,
    state: egui_winit::State,
    minimap_drag_offset: Option<(f64, f64)>,
}

impl ViewerSidebar {
    #[allow(
        clippy::cast_possible_truncation,
        reason = "egui native pixels_per_point is f32"
    )]
    pub fn new(window: &Window) -> Self {
        let context = egui::Context::default();
        configure_sidebar_style(&context);
        let state = egui_winit::State::new(
            context.clone(),
            egui::ViewportId::ROOT,
            window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        Self {
            context,
            state,
            minimap_drag_offset: None,
        }
    }

    /// Shows the sidebar only when the window's logical dimensions cannot fit all
    /// remote pixels at 1:1 readable scale; hides automatically once the full window can.
    #[must_use]
    pub fn should_show(
        surface_size: (u32, u32),
        scale_factor: f64,
        frame_size: Option<(u16, u16)>,
    ) -> bool {
        let Some((frame_w, frame_h)) = frame_size else {
            return false;
        };
        if surface_size.0 == 0 || surface_size.1 == 0 {
            return false;
        }
        let scale = scale_factor.max(1.0);
        let window_logical_w = f64::from(surface_size.0) / scale;
        let window_logical_h = f64::from(surface_size.1) / scale;
        window_logical_w + 0.5 < f64::from(frame_w) || window_logical_h + 0.5 < f64::from(frame_h)
    }

    pub fn clear_drag(&mut self) {
        self.minimap_drag_offset = None;
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "bounded non-negative sidebar pixel width fits inside u32"
    )]
    pub fn width_px(surface_width: u32, scale_factor: f64) -> u32 {
        let desired = (f64::from(SIDEBAR_WIDTH_LOGICAL) * scale_factor.max(1.0)).round() as u32;
        // Always leave at least half the window for the remote desktop canvas.
        desired.min(surface_width / 2)
    }

    pub fn on_window_event(&mut self, window: &Window, event: &WindowEvent) -> bool {
        let response = self.state.on_window_event(window, event);
        response.repaint
    }

    pub fn is_dragging(&self) -> bool {
        self.minimap_drag_offset.is_some() || self.context.is_using_pointer()
    }

    #[allow(
        clippy::cast_possible_truncation,
        reason = "egui layout geometry uses f32 logical points"
    )]
    pub fn prepare(
        &mut self,
        window: &Window,
        surface_size: (u32, u32),
        frame_size: Option<(u16, u16)>,
        session_active: bool,
        lens: &mut LensState,
        projection: LensProjection,
    ) -> SidebarFrame {
        let scale_factor = window.scale_factor();
        let pixels_per_point = scale_factor as f32;
        let layout = compute_sidebar_layout(surface_size, scale_factor, frame_size);
        let raw_input = self.state.take_egui_input(window);
        let before_zoom = lens.zoom;
        let before_center = (lens.center_x, lens.center_y);
        let minimap_rect_pts = frame_size.map(|_| layout.map_rect);
        let mut send_ctrl_alt_del = false;

        let full_output = self.context.run(raw_input, |ctx| {
            // Paint the dark sidebar background around (not over!) the live GPU minimap rect
            // so the wgpu minimap quad drawn beneath egui shines straight through at 60 fps.
            let bg_painter = ctx.layer_painter(egui::LayerId::background());
            if minimap_rect_pts.is_some() {
                paint_rect_with_cutout(&bg_painter, layout.panel_rect, layout.map_rect, SIDEBAR_BG);
            } else {
                bg_painter.rect_filled(layout.panel_rect, 0.0, SIDEBAR_BG);
            }
            bg_painter.line_segment(
                [
                    layout.panel_rect.left_top(),
                    layout.panel_rect.left_bottom(),
                ],
                egui::Stroke::new(1.0, SIDEBAR_DIVIDER),
            );

            egui::Area::new(egui::Id::new("ascry_viewer_sidebar"))
                .fixed_pos(layout.panel_rect.left_top())
                .order(egui::Order::Middle)
                .interactable(true)
                .show(ctx, |ui| {
                    ui.set_min_size(layout.panel_rect.size());
                    ui.set_max_size(layout.panel_rect.size());

                    let map_response =
                        ui.allocate_rect(layout.map_rect, egui::Sense::click_and_drag());
                    let painter = ui.painter();
                    if frame_size.is_some() {
                        handle_minimap_pointer(
                            &map_response,
                            layout.map_rect,
                            projection.uv,
                            lens,
                            &mut self.minimap_drag_offset,
                        );
                        paint_minimap_overlay(
                            painter,
                            layout.map_rect,
                            projection.uv,
                            lens.zoom > MIN_ZOOM + 1e-3,
                        );
                    } else {
                        painter.rect_filled(
                            layout.map_rect,
                            4.0,
                            egui::Color32::from_rgb(16, 17, 22),
                        );
                        painter.rect_stroke(
                            layout.map_rect,
                            4.0,
                            egui::Stroke::new(1.0, MINIMAP_BORDER),
                            egui::StrokeKind::Outside,
                        );
                    }

                    draw_zoom_controls(
                        ui,
                        layout.controls_rect,
                        layout.inner_width,
                        frame_size,
                        session_active,
                        lens,
                        projection,
                        &mut send_ctrl_alt_del,
                    );
                });
        });

        self.state
            .handle_platform_output(window, full_output.platform_output);
        let paint_jobs = self
            .context
            .tessellate(full_output.shapes, full_output.pixels_per_point);

        let minimap_rect_px = minimap_rect_pts.map(|rect| PixelRect {
            x: f64::from(rect.min.x) * scale_factor,
            y: f64::from(rect.min.y) * scale_factor,
            width: f64::from(rect.width()) * scale_factor,
            height: f64::from(rect.height()) * scale_factor,
        });
        let lens_changed = (lens.zoom - before_zoom).abs() > 1e-6
            || (lens.center_x - before_center.0).abs() > 1e-6
            || (lens.center_y - before_center.1).abs() > 1e-6;

        SidebarFrame {
            textures_delta: full_output.textures_delta,
            paint_jobs,
            screen_descriptor: egui_wgpu::ScreenDescriptor {
                size_in_pixels: [surface_size.0, surface_size.1],
                pixels_per_point,
            },
            minimap_rect_px,
            lens_changed,
            send_ctrl_alt_del,
        }
    }
}

struct SidebarLayout {
    panel_rect: egui::Rect,
    map_rect: egui::Rect,
    controls_rect: egui::Rect,
    inner_width: f32,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "egui layout geometry uses f32 logical points"
)]
fn compute_sidebar_layout(
    surface_size: (u32, u32),
    scale_factor: f64,
    frame_size: Option<(u16, u16)>,
) -> SidebarLayout {
    let sidebar_width_px = ViewerSidebar::width_px(surface_size.0, scale_factor);
    let sidebar_width_pts = (f64::from(sidebar_width_px) / scale_factor.max(1.0)) as f32;
    let total_width_pts = (f64::from(surface_size.0) / scale_factor.max(1.0)) as f32;
    let total_height_pts = (f64::from(surface_size.1) / scale_factor.max(1.0)) as f32;
    let sidebar_left_pts = (total_width_pts - sidebar_width_pts).max(0.0);

    let panel_rect = egui::Rect::from_min_max(
        egui::pos2(sidebar_left_pts, 0.0),
        egui::pos2(total_width_pts, total_height_pts),
    );
    let inner_width = (sidebar_width_pts - SIDEBAR_PADDING * 2.0).max(40.0);
    let aspect = frame_size.map_or(16.0_f32 / 9.0, |(w, h)| {
        f32::from(w).max(1.0) / f32::from(h).max(1.0)
    });
    let map_height = (inner_width / aspect).clamp(60.0, (total_height_pts * 0.45).max(60.0));
    let map_width = (map_height * aspect).min(inner_width);
    let map_x = sidebar_left_pts + (sidebar_width_pts - map_width) * 0.5;
    let map_rect = egui::Rect::from_min_size(
        egui::pos2(map_x, SIDEBAR_PADDING),
        egui::vec2(map_width, map_height),
    );
    let controls_rect = egui::Rect::from_min_max(
        egui::pos2(sidebar_left_pts + SIDEBAR_PADDING, map_rect.bottom() + 16.0),
        egui::pos2(
            total_width_pts - SIDEBAR_PADDING,
            total_height_pts - SIDEBAR_PADDING,
        ),
    );
    SidebarLayout {
        panel_rect,
        map_rect,
        controls_rect,
        inner_width,
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_arguments,
    reason = "egui slider uses f32, rounded viewport dimensions fit in u32, and controls share layout state"
)]
fn draw_zoom_controls(
    ui: &mut egui::Ui,
    controls_rect: egui::Rect,
    inner_width: f32,
    frame_size: Option<(u16, u16)>,
    session_active: bool,
    lens: &mut LensState,
    projection: LensProjection,
    send_ctrl_alt_del: &mut bool,
) {
    ui.scope_builder(egui::UiBuilder::new().max_rect(controls_rect), |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(6.0, 10.0);

        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("Zoom")
                    .size(13.0)
                    .color(egui::Color32::from_rgb(210, 214, 224)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!("{:.2}×", lens.zoom))
                        .monospace()
                        .size(13.0)
                        .color(egui::Color32::from_rgb(236, 240, 248)),
                );
            });
        });

        let mut zoom_f32 = lens.zoom as f32;
        ui.spacing_mut().slider_width = inner_width;
        let slider = egui::Slider::new(&mut zoom_f32, (MIN_ZOOM as f32)..=(MAX_ZOOM as f32))
            .show_value(false)
            .step_by(0.05);
        if ui.add(slider).changed() {
            lens.set_zoom(f64::from(zoom_f32));
        }

        ui.horizontal(|ui| {
            let is_fit = (lens.zoom - MIN_ZOOM).abs() < 0.02;
            let one_to_one = projection.logical_one_to_one_zoom;
            let is_one_to_one =
                (lens.zoom - one_to_one).abs() < 0.03 && one_to_one > MIN_ZOOM + 0.05;

            if ui.selectable_label(is_fit, "Fit").clicked() {
                lens.set_zoom(MIN_ZOOM);
                lens.center_x = 0.5;
                lens.center_y = 0.5;
            }
            if one_to_one > MIN_ZOOM + 0.05 && ui.selectable_label(is_one_to_one, "1:1").clicked() {
                lens.set_zoom(one_to_one);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("+").clicked() {
                    lens.set_zoom(lens.zoom + 0.25);
                }
                if ui.button("−").clicked() {
                    lens.set_zoom(lens.zoom - 0.25);
                }
            });
        });

        if let Some((fw, fh)) = frame_size {
            let visible_w = (f64::from(fw) * projection.uv.width()).round() as u32;
            let visible_h = (f64::from(fh) * projection.uv.height()).round() as u32;
            ui.add_space(6.0);
            ui.label(
                egui::RichText::new(format!("{visible_w}×{visible_h} / {fw}×{fh}"))
                    .monospace()
                    .size(11.0)
                    .color(egui::Color32::from_rgb(138, 145, 160)),
            );
        }

        ui.add_space(6.0);
        ui.separator();
        ui.add_space(2.0);
        ui.checkbox(&mut lens.edge_push, "Edge-push");
        ui.add_space(4.0);
        let cad = ui.add_enabled(
            session_active,
            egui::Button::new("Send Ctrl+Alt+Del").min_size(egui::vec2(inner_width, 28.0)),
        );
        if cad.clicked() {
            *send_ctrl_alt_del = true;
        }
    });
}

fn configure_sidebar_style(context: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.panel_fill = egui::Color32::TRANSPARENT;
    visuals.window_fill = egui::Color32::TRANSPARENT;
    visuals.widgets.inactive.corner_radius = 5.0.into();
    visuals.widgets.hovered.corner_radius = 5.0.into();
    visuals.widgets.active.corner_radius = 5.0.into();
    context.set_visuals(visuals);
}

fn paint_rect_with_cutout(
    painter: &egui::Painter,
    outer: egui::Rect,
    cutout: egui::Rect,
    color: egui::Color32,
) {
    // Top strip
    painter.rect_filled(
        egui::Rect::from_min_max(outer.min, egui::pos2(outer.max.x, cutout.min.y)),
        0.0,
        color,
    );
    // Bottom strip
    painter.rect_filled(
        egui::Rect::from_min_max(egui::pos2(outer.min.x, cutout.max.y), outer.max),
        0.0,
        color,
    );
    // Left strip beside cutout
    painter.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(outer.min.x, cutout.min.y),
            egui::pos2(cutout.min.x, cutout.max.y),
        ),
        0.0,
        color,
    );
    // Right strip beside cutout
    painter.rect_filled(
        egui::Rect::from_min_max(
            egui::pos2(cutout.max.x, cutout.min.y),
            egui::pos2(outer.max.x, cutout.max.y),
        ),
        0.0,
        color,
    );
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "egui painter coordinates use f32 logical points"
)]
fn paint_minimap_overlay(painter: &egui::Painter, map_rect: egui::Rect, uv: UvRect, zoomed: bool) {
    let view_box = egui::Rect::from_min_max(
        egui::pos2(
            map_rect.min.x + map_rect.width() * uv.u0 as f32,
            map_rect.min.y + map_rect.height() * uv.v0 as f32,
        ),
        egui::pos2(
            map_rect.min.x + map_rect.width() * uv.u1 as f32,
            map_rect.min.y + map_rect.height() * uv.v1 as f32,
        ),
    );
    if zoomed {
        paint_rect_with_cutout(painter, map_rect, view_box, VIEWBOX_SCRIM);
    }
    painter.rect_stroke(
        map_rect,
        2.0,
        egui::Stroke::new(1.0, MINIMAP_BORDER),
        egui::StrokeKind::Outside,
    );
    let box_color = if zoomed {
        VIEWBOX_STROKE_ACTIVE
    } else {
        VIEWBOX_STROKE_FIT
    };
    painter.rect_stroke(
        view_box,
        1.0,
        egui::Stroke::new(2.0, box_color),
        egui::StrokeKind::Inside,
    );
}

fn handle_minimap_pointer(
    response: &egui::Response,
    map_rect: egui::Rect,
    uv: UvRect,
    lens: &mut LensState,
    drag_offset: &mut Option<(f64, f64)>,
) {
    let Some(pos) = response.interact_pointer_pos() else {
        if !response.dragged() {
            *drag_offset = None;
        }
        return;
    };
    let u =
        (f64::from(pos.x - map_rect.min.x) / f64::from(map_rect.width().max(1.0))).clamp(0.0, 1.0);
    let v =
        (f64::from(pos.y - map_rect.min.y) / f64::from(map_rect.height().max(1.0))).clamp(0.0, 1.0);

    if response.drag_started() || (response.clicked() && drag_offset.is_none()) {
        *drag_offset = Some(minimap_grab_offset(u, v, uv));
    }
    if response.dragged() || response.clicked() {
        let offset = drag_offset.unwrap_or((0.0, 0.0));
        lens.set_center_clamped(u + offset.0, v + offset.1, uv);
    }
    if response.drag_stopped() {
        *drag_offset = None;
    }
}

/// Clicking inside the view box grabs it in place (no sudden jump);
/// clicking outside centers the view box immediately under the pointer.
fn minimap_grab_offset(pointer_u: f64, pointer_v: f64, uv: UvRect) -> (f64, f64) {
    if uv.contains(pointer_u, pointer_v) {
        let center_u = (uv.u0 + uv.u1) * 0.5;
        let center_v = (uv.v0 + uv.v1) * 0.5;
        (center_u - pointer_u, center_v - pointer_v)
    } else {
        (0.0, 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{UvRect, ViewerSidebar, minimap_grab_offset};

    #[test]
    fn sidebar_shows_only_when_window_is_smaller_than_remote_pixels() {
        // Before first frame arrives, keep sidebar hidden.
        assert!(!ViewerSidebar::should_show((2560, 1520), 2.0, None));
        // 14" Retina MacBook (1512x982 logical = 3024x1964 physical) viewing 2560x1440 host -> show.
        assert!(ViewerSidebar::should_show(
            (3024, 1964),
            2.0,
            Some((2560, 1440))
        ));
        // 14" Retina MacBook (1280x760 logical = 2560x1520 physical) viewing 1280x720 host -> hide.
        assert!(!ViewerSidebar::should_show(
            (2560, 1520),
            2.0,
            Some((1280, 720))
        ));
        // Shrinking the window below 1280x720 logical -> show again.
        assert!(ViewerSidebar::should_show(
            (2000, 1520),
            2.0,
            Some((1280, 720))
        ));
        // 1x 2560x1440 monitor fitting a 2560x1440 host exactly -> hide.
        assert!(!ViewerSidebar::should_show(
            (2560, 1440),
            1.0,
            Some((2560, 1440))
        ));
        // 1x 2560x1440 monitor resized slightly shorter than 1440 -> show.
        assert!(ViewerSidebar::should_show(
            (2560, 1300),
            1.0,
            Some((2560, 1440))
        ));
    }

    #[test]
    fn minimap_grab_preserves_offset_inside_box_and_centers_outside() {
        let uv = UvRect {
            u0: 0.2,
            v0: 0.2,
            u1: 0.6,
            v1: 0.6,
        };
        // Box center is (0.4, 0.4). Clicking at (0.3, 0.5) inside keeps offset (+0.1, -0.1).
        let inside = minimap_grab_offset(0.3, 0.5, uv);
        assert!((inside.0 - 0.1).abs() < 1e-6);
        assert!((inside.1 - (-0.1)).abs() < 1e-6);
        // Clicking outside at (0.9, 0.1) jumps center directly to pointer (zero offset).
        assert_eq!(minimap_grab_offset(0.9, 0.1, uv), (0.0, 0.0));
    }
}
