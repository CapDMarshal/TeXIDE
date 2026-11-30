use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use gtk4::glib;
use gtk4::prelude::*;

use crate::pdf::cache::{CachedPage, DEFAULT_CACHE_CAPACITY, LruPageCache, PageCacheKey};
use crate::pdf::document::{
    DEFAULT_LOGICAL_DPI, PDF_POINTS_PER_INCH, PdfDocument, PdfError, compute_monitor_base_scale,
};
use crate::synctex::bridge::{SyncTexForwardBox, SyncTexForwardResult};

const PAGE_GAP: f64 = 16.0;
const PAGE_PAD: f64 = 16.0;
const MIN_ZOOM: f64 = 0.25;
const MAX_ZOOM: f64 = 4.0;
const ZOOM_STEP: f64 = 1.15;
const SYNCTEX_HIGHLIGHT_MS: u64 = 1500;

/// Active zoom calculation mode for the PDF viewer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ZoomMode {
    Custom(f64),
    FitWidth,
    FitPage,
}

#[derive(Debug, Clone, Copy)]
struct PageRect {
    index: usize,
    y_top: f64,
    width: f64,
    height: f64,
}

struct PdfViewerInner {
    doc: Option<PdfDocument>,
    doc_generation: u64,
    cache: LruPageCache<CachedPage>,
    zoom_mode: ZoomMode,
    custom_zoom: f64,
    base_scale: f64,
    last_page_text: String,
    last_zoom_text: String,
    last_status_error: Option<String>,
    highlight: Option<(SyncTexForwardBox, u64)>,
    highlight_seq: u64,
}

/// Lazy-rendering, HiDPI-aware Poppler PDF viewer backed by a bounded LRU page cache.
#[derive(Clone)]
pub struct PdfViewerPane {
    root: gtk4::Box,
    stack: gtk4::Stack,
    scrolled: gtk4::ScrolledWindow,
    area: gtk4::DrawingArea,
    page_label: gtk4::Label,
    zoom_reset_btn: gtk4::Button,
    fit_width_btn: gtk4::ToggleButton,
    fit_page_btn: gtk4::ToggleButton,
    empty_detail_label: gtk4::Label,
    inner: Rc<RefCell<PdfViewerInner>>,
}

impl PdfViewerPane {
    /// Creates a new PDF viewer pane with toolbar controls and `Ctrl+Click` SyncTeX inverse callback.
    pub fn new<FInv>(viewer_only_hint: bool, on_inverse_click: FInv) -> Self
    where
        FInv: Fn(usize, f64, f64) + 'static,
    {
        let page_label = gtk4::Label::builder()
            .label("Page 0 / 0")
            .width_chars(12)
            .xalign(0.0)
            .build();

        let zoom_out_btn = gtk4::Button::from_icon_name("zoom-out-symbolic");
        zoom_out_btn.set_tooltip_text(Some("Zoom Out (Ctrl+-)"));

        let zoom_reset_btn = gtk4::Button::builder()
            .label("100%")
            .css_classes(["flat"])
            .tooltip_text("Click to reset zoom to 100% physical paper size")
            .build();

        let zoom_in_btn = gtk4::Button::from_icon_name("zoom-in-symbolic");
        zoom_in_btn.set_tooltip_text(Some("Zoom In (Ctrl+=)"));

        let fit_width_btn = gtk4::ToggleButton::builder()
            .label("Fit Width")
            .active(true)
            .tooltip_text("Fit page width to viewport (Ctrl+0)")
            .build();

        let fit_page_btn = gtk4::ToggleButton::builder()
            .label("Fit Page")
            .active(false)
            .tooltip_text("Fit entire page in viewport")
            .build();

        let toolbar = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Horizontal)
            .spacing(6)
            .margin_start(8)
            .margin_end(8)
            .margin_top(4)
            .margin_bottom(4)
            .build();

        let spacer = gtk4::Box::builder().hexpand(true).build();
        toolbar.append(&page_label);
        toolbar.append(&spacer);
        toolbar.append(&zoom_out_btn);
        toolbar.append(&zoom_reset_btn);
        toolbar.append(&zoom_in_btn);
        toolbar.append(&fit_width_btn);
        toolbar.append(&fit_page_btn);

        let area = gtk4::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
            .focusable(true)
            .build();

        let scrolled = gtk4::ScrolledWindow::builder()
            .hexpand(true)
            .vexpand(true)
            .child(&area)
            .build();

        let empty_icon = gtk4::Image::builder()
            .icon_name("application-pdf-symbolic")
            .pixel_size(48)
            .build();
        let empty_heading = gtk4::Label::builder()
            .label("PDF Preview")
            .css_classes(["title-2"])
            .build();
        let empty_detail_label = gtk4::Label::builder()
            .label(if viewer_only_hint {
                "Compiling document to .build/..."
            } else {
                "Press Ctrl+B or save a .tex file to compile and preview PDF."
            })
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .css_classes(["dim-label"])
            .build();

        let empty_box = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .valign(gtk4::Align::Center)
            .halign(gtk4::Align::Center)
            .spacing(10)
            .margin_start(24)
            .margin_end(24)
            .hexpand(true)
            .vexpand(true)
            .build();
        empty_box.append(&empty_icon);
        empty_box.append(&empty_heading);
        empty_box.append(&empty_detail_label);

        let stack = gtk4::Stack::builder().hexpand(true).vexpand(true).build();
        stack.add_named(&empty_box, Some("empty"));
        stack.add_named(&scrolled, Some("viewer"));
        stack.set_visible_child_name("empty");

        let root = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .hexpand(true)
            .vexpand(true)
            .build();
        root.append(&toolbar);
        root.append(&gtk4::Separator::new(gtk4::Orientation::Horizontal));
        root.append(&stack);

        let inner = Rc::new(RefCell::new(PdfViewerInner {
            doc: None,
            doc_generation: 0,
            cache: LruPageCache::new(DEFAULT_CACHE_CAPACITY),
            zoom_mode: ZoomMode::FitWidth,
            custom_zoom: 1.0,
            base_scale: DEFAULT_LOGICAL_DPI / PDF_POINTS_PER_INCH,
            last_page_text: String::from("Page 0 / 0"),
            last_zoom_text: String::from("100%"),
            last_status_error: None,
            highlight: None,
            highlight_seq: 0,
        }));

        let pane = Self {
            root,
            stack,
            scrolled,
            area,
            page_label,
            zoom_reset_btn,
            fit_width_btn,
            fit_page_btn,
            empty_detail_label,
            inner,
        };

        pane.wire_drawing_and_controls(&zoom_out_btn, &zoom_in_btn, Rc::new(on_inverse_click));
        pane
    }

    /// Returns the root GTK widget for embedding in the main `Paned` layout.
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Moves keyboard focus to the PDF viewer canvas.
    pub fn focus(&self) {
        self.area.grab_focus();
    }

    /// Loads or reloads a PDF from `path`, preserving scroll position and zoom mode.
    ///
    /// If Poppler fails to open a corrupt or mid-write file, the previously valid
    /// document and rendered cache remain intact and the `PdfError` is returned.
    pub fn reload_pdf(&self, path: &Path) -> Result<usize, PdfError> {
        let new_doc = match PdfDocument::open(path) {
            Ok(doc) => doc,
            Err(err) => {
                let is_empty = { self.inner.borrow().doc.is_none() };
                if is_empty {
                    self.empty_detail_label.set_label(&err.to_string());
                }
                self.inner.borrow_mut().last_status_error = Some(err.to_string());
                return Err(err);
            }
        };

        let page_count = new_doc.page_count();
        let vadj = self.scrolled.vadjustment();
        let prev_scroll_y = vadj.value();

        {
            let mut inner = self.inner.borrow_mut();
            inner.doc_generation = inner.doc_generation.saturating_add(1);
            let doc_gen = inner.doc_generation;
            inner.cache.invalidate_stale_generations(doc_gen);
            inner.doc = Some(new_doc);
            inner.last_status_error = None;
        }

        self.refresh_monitor_base_scale();
        self.stack.set_visible_child_name("viewer");
        self.update_content_size();
        self.area.queue_draw();

        // Restore the user's vertical scroll position once GTK updates adjustment bounds.
        let scrolled_clone = self.scrolled.clone();
        glib::idle_add_local_once(move || {
            let adj = scrolled_clone.vadjustment();
            let max_scroll = (adj.upper() - adj.page_size()).max(0.0);
            adj.set_value(prev_scroll_y.clamp(0.0, max_scroll));
        });

        Ok(page_count)
    }

    /// Scrolls the viewport to the SyncTeX forward-search target and shows a timed highlight box.
    pub fn scroll_to_and_highlight(&self, result: &SyncTexForwardResult) {
        let target = &result.primary;
        let (vp_w, vp_h) = self.viewport_dimensions();

        let (scroll_y_target, token) = {
            let mut inner = self.inner.borrow_mut();
            let Some(ref doc) = inner.doc else {
                return;
            };
            let zoom = compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h, inner.base_scale);
            let effective_scale = zoom * inner.base_scale;
            let (rects, _, _) = compute_page_layout(doc, effective_scale);
            let page_idx = target.page.saturating_sub(1);
            let rect = rects.get(page_idx).or_else(|| rects.last()).copied();
            let y_dest = rect
                .map(|r| r.y_top + target.y * effective_scale - vp_h * 0.35)
                .unwrap_or(0.0);

            inner.highlight_seq = inner.highlight_seq.saturating_add(1);
            let token = inner.highlight_seq;
            inner.highlight = Some((target.clone(), token));
            (y_dest, token)
        };

        let adj = self.scrolled.vadjustment();
        let max_scroll = (adj.upper() - adj.page_size()).max(0.0);
        adj.set_value(scroll_y_target.clamp(0.0, max_scroll));
        self.area.queue_draw();

        let this = self.clone();
        glib::timeout_add_local_once(Duration::from_millis(SYNCTEX_HIGHLIGHT_MS), move || {
            let should_redraw = {
                let mut inner = this.inner.borrow_mut();
                if inner.highlight.as_ref().is_some_and(|(_, t)| *t == token) {
                    inner.highlight = None;
                    true
                } else {
                    false
                }
            };
            if should_redraw {
                this.area.queue_draw();
            }
        });
    }

    /// Increases zoom level, switching out of Fit modes into custom zoom.
    pub fn zoom_in(&self) {
        let current = self.effective_zoom_or_default();
        self.set_custom_zoom((current * ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM));
    }

    /// Decreases zoom level, switching out of Fit modes into custom zoom.
    pub fn zoom_out(&self) {
        let current = self.effective_zoom_or_default();
        self.set_custom_zoom((current / ZOOM_STEP).clamp(MIN_ZOOM, MAX_ZOOM));
    }

    /// Sets zoom to 100% (1:1 true physical paper size calibrated to monitor logical DPI).
    pub fn reset_physical_zoom(&self) {
        self.set_custom_zoom(1.0);
    }

    /// Switches to Fit Width mode.
    pub fn set_fit_width(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.zoom_mode = ZoomMode::FitWidth;
        }
        self.fit_width_btn.set_active(true);
        self.fit_page_btn.set_active(false);
        self.update_content_size();
        self.area.queue_draw();
    }

    /// Switches to Fit Page mode.
    pub fn set_fit_page(&self) {
        {
            let mut inner = self.inner.borrow_mut();
            inner.zoom_mode = ZoomMode::FitPage;
        }
        self.fit_width_btn.set_active(false);
        self.fit_page_btn.set_active(true);
        self.update_content_size();
        self.area.queue_draw();
    }

    fn set_custom_zoom(&self, zoom: f64) {
        let clamped = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        {
            let mut inner = self.inner.borrow_mut();
            inner.custom_zoom = clamped;
            inner.zoom_mode = ZoomMode::Custom(clamped);
        }
        self.fit_width_btn.set_active(false);
        self.fit_page_btn.set_active(false);
        self.update_content_size();
        self.area.queue_draw();
    }

    fn wire_drawing_and_controls(
        &self,
        zoom_out_btn: &gtk4::Button,
        zoom_in_btn: &gtk4::Button,
        on_inverse_click: Rc<dyn Fn(usize, f64, f64) + 'static>,
    ) {
        let pane = self.clone();
        zoom_in_btn.connect_clicked(move |_| {
            pane.zoom_in();
        });

        let pane = self.clone();
        zoom_out_btn.connect_clicked(move |_| {
            pane.zoom_out();
        });

        let pane = self.clone();
        self.zoom_reset_btn.connect_clicked(move |_| {
            pane.reset_physical_zoom();
        });

        let pane = self.clone();
        self.fit_width_btn.connect_clicked(move |btn| {
            let is_fit_width = { matches!(pane.inner.borrow().zoom_mode, ZoomMode::FitWidth) };
            if btn.is_active() {
                pane.set_fit_width();
            } else if is_fit_width {
                btn.set_active(true);
            }
        });

        let pane = self.clone();
        self.fit_page_btn.connect_clicked(move |btn| {
            let is_fit_page = { matches!(pane.inner.borrow().zoom_mode, ZoomMode::FitPage) };
            if btn.is_active() {
                pane.set_fit_page();
            } else if is_fit_page {
                btn.set_active(true);
            }
        });

        // Recompute layout and redraw when viewport size changes.
        let pane = self.clone();
        self.area.connect_resize(move |_, _, _| {
            pane.update_content_size();
            pane.area.queue_draw();
        });

        // Query monitor DPI once realized and watch for monitor transitions (enter-monitor).
        let pane = self.clone();
        self.area.connect_realize(move |area| {
            pane.refresh_monitor_base_scale();
            if let Some(surface) = area.native().and_then(|n| n.surface()) {
                let pane_mon = pane.clone();
                surface.connect_enter_monitor(move |_, monitor| {
                    pane_mon.apply_monitor(monitor);
                });
            }
        });

        let pane = self.clone();
        self.area.connect_map(move |_| {
            pane.refresh_monitor_base_scale();
        });

        // Redraw on monitor DPI scale changes (1x <-> 2x).
        let pane = self.clone();
        self.area.connect_scale_factor_notify(move |_| {
            pane.refresh_monitor_base_scale();
            pane.update_content_size();
            pane.area.queue_draw();
        });

        // Redraw as the user scrolls vertically so new viewport pages render lazily.
        let area_scroll = self.area.clone();
        self.scrolled.vadjustment().connect_value_changed(move |_| {
            area_scroll.queue_draw();
        });

        // Support Ctrl+Scroll wheel zooming directly inside the PDF viewport.
        let scroll_ctrl =
            gtk4::EventControllerScroll::new(gtk4::EventControllerScrollFlags::VERTICAL);
        let pane = self.clone();
        scroll_ctrl.connect_scroll(move |ctrl, _dx, dy| {
            let state = ctrl.current_event_state();
            if state.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
                if dy < 0.0 {
                    pane.zoom_in();
                } else if dy > 0.0 {
                    pane.zoom_out();
                }
                return glib::Propagation::Stop;
            }
            glib::Propagation::Proceed
        });
        self.scrolled.add_controller(scroll_ctrl);

        // Support Ctrl+Click SyncTeX inverse search.
        let click_ctrl = gtk4::GestureClick::new();
        let pane = self.clone();
        click_ctrl.connect_released(move |gesture, _n_press, x, y| {
            let state = gesture.current_event_state();
            if !state.contains(gtk4::gdk::ModifierType::CONTROL_MASK) {
                return;
            }
            if let Some((page, pdf_x, pdf_y)) = pane.widget_coords_to_pdf(x, y) {
                on_inverse_click(page, pdf_x, pdf_y);
            }
        });
        self.area.add_controller(click_ctrl);

        let pane = self.clone();
        self.area.set_draw_func(move |area, cr, width, height| {
            pane.draw_viewport(area, cr, f64::from(width), f64::from(height));
        });
    }

    fn refresh_monitor_base_scale(&self) {
        let Some(surface) = self.area.native().and_then(|n| n.surface()) else {
            return;
        };
        let display = gtk4::prelude::WidgetExt::display(&self.area);
        if let Some(monitor) = display.monitor_at_surface(&surface) {
            self.apply_monitor(&monitor);
        }
    }

    fn apply_monitor(&self, monitor: &gtk4::gdk::Monitor) {
        let geom = monitor.geometry();
        let (_, new_base_scale) = compute_monitor_base_scale(geom.width(), monitor.width_mm());
        let changed = {
            let mut inner = self.inner.borrow_mut();
            if (inner.base_scale - new_base_scale).abs() > 1e-4 {
                inner.base_scale = new_base_scale;
                true
            } else {
                false
            }
        };
        if changed {
            self.update_content_size();
            self.area.queue_draw();
        }
    }

    fn widget_coords_to_pdf(&self, click_x: f64, click_y: f64) -> Option<(usize, f64, f64)> {
        let (vp_w, vp_h) = self.viewport_dimensions();
        let draw_w = f64::from(self.area.width()).max(vp_w);
        let inner = self.inner.borrow();
        let doc = inner.doc.as_ref()?;
        let zoom = compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h, inner.base_scale);
        let effective_scale = zoom * inner.base_scale;
        let (rects, _, _) = compute_page_layout(doc, effective_scale);

        let rect = rects
            .iter()
            .find(|r| click_y >= r.y_top && click_y <= r.y_top + r.height)
            .or_else(|| {
                rects
                    .iter()
                    .min_by_key(|r| ((r.y_top + r.height * 0.5) - click_y).abs() as i64)
            })?;

        let page_x = ((draw_w - rect.width) * 0.5).max(PAGE_PAD);
        let pdf_x = ((click_x - page_x) / effective_scale).max(0.0);
        let pdf_y = ((click_y - rect.y_top) / effective_scale).max(0.0);
        Some((rect.index + 1, pdf_x, pdf_y))
    }

    fn effective_zoom_or_default(&self) -> f64 {
        let inner = self.inner.borrow();
        let Some(ref doc) = inner.doc else {
            return inner.custom_zoom;
        };
        let (vp_w, vp_h) = self.viewport_dimensions();
        compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h, inner.base_scale)
    }

    fn viewport_dimensions(&self) -> (f64, f64) {
        let vp_w = f64::from(self.scrolled.width()).max(320.0);
        let vp_h = f64::from(self.scrolled.height()).max(240.0);
        (vp_w, vp_h)
    }

    fn update_content_size(&self) {
        let (vp_w, vp_h) = self.viewport_dimensions();
        let (total_w, total_h, zoom_mode) = {
            let inner = self.inner.borrow();
            let Some(ref doc) = inner.doc else {
                return;
            };
            let zoom = compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h, inner.base_scale);
            let effective_scale = zoom * inner.base_scale;
            let (_, max_w, total_h) = compute_page_layout(doc, effective_scale);
            (max_w + 2.0 * PAGE_PAD, total_h, inner.zoom_mode)
        };

        let target_w = match zoom_mode {
            ZoomMode::Custom(_) if total_w > vp_w => total_w.ceil() as i32,
            _ => 0,
        };
        let target_h = total_h.ceil().max(1.0) as i32;

        if self.area.content_width() != target_w {
            self.area.set_content_width(target_w);
        }
        if self.area.content_height() != target_h {
            self.area.set_content_height(target_h);
        }
    }

    fn draw_viewport(
        &self,
        area: &gtk4::DrawingArea,
        cr: &gtk4::cairo::Context,
        draw_w: f64,
        _draw_h: f64,
    ) {
        let (vp_w, vp_h) = self.viewport_dimensions();
        let scale_factor = area.scale_factor().max(1);
        let scale_f = f64::from(scale_factor);
        let vadj = self.scrolled.vadjustment();
        let scroll_y = vadj.value();
        let visible_h = vadj.page_size().max(vp_h);

        let (new_page_text, new_zoom_text) = {
            let mut inner = self.inner.borrow_mut();
            let Some(doc) = inner.doc.take() else {
                return;
            };

            let base_scale = inner.base_scale;
            let base_scale_milli = (base_scale * 1000.0).round().clamp(100.0, 10000.0) as u32;
            let zoom = compute_effective_zoom(&doc, inner.zoom_mode, vp_w, vp_h, base_scale);
            let effective_scale = zoom * base_scale;
            let zoom_milli = (zoom * 1000.0).round().clamp(100.0, 10000.0) as u32;
            let doc_generation = inner.doc_generation;
            let highlight_box = inner.highlight.as_ref().map(|(b, _)| b.clone());
            let (rects, _max_w, _total_h) = compute_page_layout(&doc, effective_scale);

            let visible_indices: Vec<usize> = rects
                .iter()
                .filter(|r| (r.y_top + r.height) >= scroll_y && r.y_top <= (scroll_y + visible_h))
                .map(|r| r.index)
                .collect();

            let total_pages = rects.len();
            let current_page_one_based = visible_indices.first().map(|i| i + 1).unwrap_or(1);

            let page_text = format!("Page {current_page_one_based} / {total_pages}");
            let update_page = if inner.last_page_text != page_text {
                inner.last_page_text = page_text.clone();
                Some(page_text)
            } else {
                None
            };

            let zoom_text = format!("{}%", (zoom * 100.0).round() as u32);
            let update_zoom = if inner.last_zoom_text != zoom_text {
                inner.last_zoom_text = zoom_text.clone();
                Some(zoom_text)
            } else {
                None
            };

            // Pre-render visible pages plus ±1 buffer page ONLY (never pre-render entire PDF).
            if let (Some(&first), Some(&last)) = (visible_indices.first(), visible_indices.last()) {
                let start_buf = first.saturating_sub(1);
                let end_buf = (last + 1).min(total_pages.saturating_sub(1));
                for idx in start_buf..=end_buf {
                    let key = PageCacheKey {
                        doc_generation,
                        page_index: idx,
                        zoom_milli,
                        base_scale_milli,
                        scale_factor,
                    };
                    if inner.cache.get(&key).is_none()
                        && let Ok(rendered) = doc.render_page(idx, effective_scale, scale_factor)
                    {
                        inner.cache.insert(key, rendered);
                    }
                }
            }

            // Paint each visible page from the bounded LRU cache.
            for idx in visible_indices {
                let Some(rect) = rects.get(idx) else {
                    continue;
                };
                let page_x = ((draw_w - rect.width) * 0.5).max(PAGE_PAD);
                let page_y = rect.y_top;

                // Subtle drop shadow and crisp page border.
                cr.set_source_rgba(0.0, 0.0, 0.0, 0.28);
                cr.rectangle(page_x + 2.0, page_y + 3.0, rect.width, rect.height);
                let _ = cr.fill();

                let key = PageCacheKey {
                    doc_generation,
                    page_index: idx,
                    zoom_milli,
                    base_scale_milli,
                    scale_factor,
                };

                if let Some(cached) = inner.cache.get(&key) {
                    let _ = cr.save();
                    cr.translate(page_x, page_y);
                    cr.scale(1.0 / scale_f, 1.0 / scale_f);
                    let _ = cr.set_source_surface(&cached.surface, 0.0, 0.0);
                    let _ = cr.paint();
                    let _ = cr.restore();
                } else {
                    cr.set_source_rgb(0.95, 0.95, 0.95);
                    cr.rectangle(page_x, page_y, rect.width, rect.height);
                    let _ = cr.fill();
                }

                // Draw timed SyncTeX forward-search highlight overlay when active on this page.
                if let Some(ref hl) = highlight_box
                    && hl.page == idx + 1
                {
                    let hx = page_x + hl.x * effective_scale;
                    let hy = page_y + hl.y * effective_scale;
                    let hw = (hl.width * effective_scale).max(24.0);
                    let hh = (hl.height * effective_scale).max(12.0);
                    cr.set_source_rgba(0.98, 0.78, 0.18, 0.30);
                    cr.rectangle(hx, hy, hw, hh);
                    let _ = cr.fill();
                    cr.set_source_rgba(0.95, 0.60, 0.05, 0.85);
                    cr.set_line_width(1.5);
                    cr.rectangle(hx, hy, hw, hh);
                    let _ = cr.stroke();
                }
            }

            inner.doc = Some(doc);
            (update_page, update_zoom)
        };

        if let Some(text) = new_page_text {
            self.page_label.set_label(&text);
        }
        if let Some(text) = new_zoom_text {
            self.zoom_reset_btn.set_label(&text);
        }
    }
}

fn compute_effective_zoom(
    doc: &PdfDocument,
    mode: ZoomMode,
    viewport_w: f64,
    viewport_h: f64,
    base_scale: f64,
) -> f64 {
    let safe_base = base_scale.max(0.1);
    match mode {
        ZoomMode::Custom(z) => z.clamp(MIN_ZOOM, MAX_ZOOM),
        ZoomMode::FitWidth => {
            let avail_w = (viewport_w - 2.0 * PAGE_PAD).max(120.0);
            (avail_w / (doc.max_page_width() * safe_base)).clamp(MIN_ZOOM, MAX_ZOOM)
        }
        ZoomMode::FitPage => {
            let avail_w = (viewport_w - 2.0 * PAGE_PAD).max(120.0);
            let avail_h = (viewport_h - 2.0 * PAGE_PAD).max(120.0);
            let zw = avail_w / (doc.max_page_width() * safe_base);
            let zh = avail_h / (doc.max_page_height() * safe_base);
            zw.min(zh).clamp(MIN_ZOOM, MAX_ZOOM)
        }
    }
}

fn compute_page_layout(doc: &PdfDocument, effective_scale: f64) -> (Vec<PageRect>, f64, f64) {
    let count = doc.page_count();
    let mut rects = Vec::with_capacity(count);
    let mut y = PAGE_PAD;
    let mut max_w = 0.0_f64;

    for index in 0..count {
        let (pts_w, pts_h) = doc.page_dimensions(index).unwrap_or((595.0, 842.0));
        let width = (pts_w * effective_scale).max(1.0);
        let height = (pts_h * effective_scale).max(1.0);
        max_w = max_w.max(width);
        rects.push(PageRect {
            index,
            y_top: y,
            width,
            height,
        });
        y += height + PAGE_GAP;
    }

    let total_h = if count == 0 {
        PAGE_PAD * 2.0
    } else {
        y - PAGE_GAP + PAGE_PAD
    };

    (rects, max_w, total_h)
}
