use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use gtk4::glib;
use gtk4::prelude::*;

use crate::pdf::cache::{CachedPage, DEFAULT_CACHE_CAPACITY, LruPageCache, PageCacheKey};
use crate::pdf::document::{PdfDocument, PdfError};

const PAGE_GAP: f64 = 16.0;
const PAGE_PAD: f64 = 16.0;
const MIN_ZOOM: f64 = 0.25;
const MAX_ZOOM: f64 = 4.0;
const ZOOM_STEP: f64 = 1.15;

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
    last_page_text: String,
    last_zoom_text: String,
    last_status_error: Option<String>,
}

/// Lazy-rendering, HiDPI-aware Poppler PDF viewer backed by a bounded LRU page cache.
#[derive(Clone)]
pub struct PdfViewerPane {
    root: gtk4::Box,
    stack: gtk4::Stack,
    scrolled: gtk4::ScrolledWindow,
    area: gtk4::DrawingArea,
    page_label: gtk4::Label,
    zoom_label: gtk4::Label,
    fit_width_btn: gtk4::ToggleButton,
    fit_page_btn: gtk4::ToggleButton,
    empty_detail_label: gtk4::Label,
    inner: Rc<RefCell<PdfViewerInner>>,
}

impl PdfViewerPane {
    /// Creates a new PDF viewer pane with toolbar controls and an empty-state view.
    pub fn new(viewer_only_hint: bool) -> Self {
        let page_label = gtk4::Label::builder()
            .label("Page 0 / 0")
            .width_chars(12)
            .xalign(0.0)
            .build();

        let zoom_out_btn = gtk4::Button::from_icon_name("zoom-out-symbolic");
        zoom_out_btn.set_tooltip_text(Some("Zoom Out (Ctrl+-)"));

        let zoom_label = gtk4::Label::builder()
            .label("Fit")
            .width_chars(6)
            .xalign(0.5)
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
        toolbar.append(&zoom_label);
        toolbar.append(&zoom_in_btn);
        toolbar.append(&fit_width_btn);
        toolbar.append(&fit_page_btn);

        let area = gtk4::DrawingArea::builder()
            .hexpand(true)
            .vexpand(true)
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
            last_page_text: String::from("Page 0 / 0"),
            last_zoom_text: String::from("Fit"),
            last_status_error: None,
        }));

        let pane = Self {
            root,
            stack,
            scrolled,
            area,
            page_label,
            zoom_label,
            fit_width_btn,
            fit_page_btn,
            empty_detail_label,
            inner,
        };

        pane.wire_drawing_and_controls(&zoom_out_btn, &zoom_in_btn);
        pane
    }

    /// Returns the root GTK widget for embedding in the main `Paned` layout.
    pub fn widget(&self) -> &gtk4::Box {
        &self.root
    }

    /// Loads or reloads a PDF from `path`, preserving scroll position and zoom mode.
    ///
    /// If Poppler fails to open a corrupt or mid-write file, the previously valid
    /// document and rendered cache remain intact and the `PdfError` is returned.
    pub fn reload_pdf(&self, path: &Path) -> Result<usize, PdfError> {
        let new_doc = match PdfDocument::open(path) {
            Ok(doc) => doc,
            Err(err) => {
                if self.inner.borrow().doc.is_none() {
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

    fn wire_drawing_and_controls(&self, zoom_out_btn: &gtk4::Button, zoom_in_btn: &gtk4::Button) {
        let pane = self.clone();
        zoom_in_btn.connect_clicked(move |_| {
            pane.zoom_in();
        });

        let pane = self.clone();
        zoom_out_btn.connect_clicked(move |_| {
            pane.zoom_out();
        });

        let pane = self.clone();
        self.fit_width_btn.connect_clicked(move |btn| {
            if btn.is_active() {
                pane.set_fit_width();
            } else if matches!(pane.inner.borrow().zoom_mode, ZoomMode::FitWidth) {
                btn.set_active(true);
            }
        });

        let pane = self.clone();
        self.fit_page_btn.connect_clicked(move |btn| {
            if btn.is_active() {
                pane.set_fit_page();
            } else if matches!(pane.inner.borrow().zoom_mode, ZoomMode::FitPage) {
                btn.set_active(true);
            }
        });

        // Recompute layout and redraw when viewport size changes.
        let pane = self.clone();
        self.area.connect_resize(move |_, _, _| {
            pane.update_content_size();
            pane.area.queue_draw();
        });

        // Redraw on monitor DPI scale changes (1x <-> 2x).
        let area_clone = self.area.clone();
        self.area.connect_scale_factor_notify(move |_| {
            area_clone.queue_draw();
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

        let pane = self.clone();
        self.area.set_draw_func(move |area, cr, width, height| {
            pane.draw_viewport(area, cr, f64::from(width), f64::from(height));
        });
    }

    fn effective_zoom_or_default(&self) -> f64 {
        let inner = self.inner.borrow();
        let Some(ref doc) = inner.doc else {
            return inner.custom_zoom;
        };
        let (vp_w, vp_h) = self.viewport_dimensions();
        compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h)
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
            let zoom = compute_effective_zoom(doc, inner.zoom_mode, vp_w, vp_h);
            let (_, max_w, total_h) = compute_page_layout(doc, zoom);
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

        let mut inner = self.inner.borrow_mut();
        let Some(doc) = inner.doc.take() else {
            return;
        };

        let zoom = compute_effective_zoom(&doc, inner.zoom_mode, vp_w, vp_h);
        let zoom_milli = (zoom * 1000.0).round().clamp(100.0, 10000.0) as u32;
        let doc_generation = inner.doc_generation;
        let (rects, _max_w, _total_h) = compute_page_layout(&doc, zoom);

        let visible_indices: Vec<usize> = rects
            .iter()
            .filter(|r| (r.y_top + r.height) >= scroll_y && r.y_top <= (scroll_y + visible_h))
            .map(|r| r.index)
            .collect();

        let total_pages = rects.len();
        let current_page_one_based = visible_indices.first().map(|i| i + 1).unwrap_or(1);

        let page_text = format!("Page {current_page_one_based} / {total_pages}");
        if inner.last_page_text != page_text {
            inner.last_page_text = page_text.clone();
            self.page_label.set_label(&page_text);
        }

        let zoom_text = format!("{}%", (zoom * 100.0).round() as u32);
        if inner.last_zoom_text != zoom_text {
            inner.last_zoom_text = zoom_text.clone();
            self.zoom_label.set_label(&zoom_text);
        }

        // Pre-render visible pages plus ±1 buffer page ONLY (never pre-render entire PDF).
        if let (Some(&first), Some(&last)) = (visible_indices.first(), visible_indices.last()) {
            let start_buf = first.saturating_sub(1);
            let end_buf = (last + 1).min(total_pages.saturating_sub(1));
            for idx in start_buf..=end_buf {
                let key = PageCacheKey {
                    doc_generation,
                    page_index: idx,
                    zoom_milli,
                    scale_factor,
                };
                if inner.cache.get(&key).is_none()
                    && let Ok(rendered) = doc.render_page(idx, zoom, scale_factor)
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
        }

        inner.doc = Some(doc);
    }
}

fn compute_effective_zoom(
    doc: &PdfDocument,
    mode: ZoomMode,
    viewport_w: f64,
    viewport_h: f64,
) -> f64 {
    match mode {
        ZoomMode::Custom(z) => z.clamp(MIN_ZOOM, MAX_ZOOM),
        ZoomMode::FitWidth => {
            let avail_w = (viewport_w - 2.0 * PAGE_PAD).max(120.0);
            (avail_w / doc.max_page_width()).clamp(MIN_ZOOM, MAX_ZOOM)
        }
        ZoomMode::FitPage => {
            let avail_w = (viewport_w - 2.0 * PAGE_PAD).max(120.0);
            let avail_h = (viewport_h - 2.0 * PAGE_PAD).max(120.0);
            let zw = avail_w / doc.max_page_width();
            let zh = avail_h / doc.max_page_height();
            zw.min(zh).clamp(MIN_ZOOM, MAX_ZOOM)
        }
    }
}

fn compute_page_layout(doc: &PdfDocument, zoom: f64) -> (Vec<PageRect>, f64, f64) {
    let count = doc.page_count();
    let mut rects = Vec::with_capacity(count);
    let mut y = PAGE_PAD;
    let mut max_w = 0.0_f64;

    for index in 0..count {
        let (pts_w, pts_h) = doc.page_dimensions(index).unwrap_or((595.0, 842.0));
        let width = (pts_w * zoom).max(1.0);
        let height = (pts_h * zoom).max(1.0);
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
