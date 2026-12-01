use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::pdf::cache::CachedPage;

/// Fallback logical monitor DPI when EDID metrics are missing or implausible.
pub const DEFAULT_LOGICAL_DPI: f64 = 96.0;
/// Standard typographic PDF points per physical inch.
pub const PDF_POINTS_PER_INCH: f64 = 72.0;
const MIN_SANE_DPI: f64 = 50.0;
const MAX_SANE_DPI: f64 = 300.0;

/// Computes `(logical_dpi, base_scale)` where `base_scale = logical_dpi / 72.0`.
///
/// Falls back cleanly to `96.0` DPI when geometry/EDID values are non-positive or fall
/// outside `[50.0, 300.0]` DPI (guarding against bogus monitor EDID millimeter data).
pub fn compute_monitor_base_scale(geom_width_px: i32, width_mm: i32) -> (f64, f64) {
    if geom_width_px <= 0 || width_mm <= 0 {
        return (
            DEFAULT_LOGICAL_DPI,
            DEFAULT_LOGICAL_DPI / PDF_POINTS_PER_INCH,
        );
    }
    let width_inches = f64::from(width_mm) / 25.4;
    let logical_dpi = f64::from(geom_width_px) / width_inches;
    if !logical_dpi.is_finite() || !(MIN_SANE_DPI..=MAX_SANE_DPI).contains(&logical_dpi) {
        return (
            DEFAULT_LOGICAL_DPI,
            DEFAULT_LOGICAL_DPI / PDF_POINTS_PER_INCH,
        );
    }
    (logical_dpi, logical_dpi / PDF_POINTS_PER_INCH)
}

/// Errors raised when opening or rendering PDF documents via Poppler.
#[derive(Debug, Error)]
pub enum PdfError {
    #[error("failed to open PDF '{path}': {reason}")]
    OpenFailed { path: PathBuf, reason: String },
    #[error("PDF document '{0}' has zero pages")]
    EmptyDocument(PathBuf),
    #[error("PDF page index {index} out of bounds (total {total})")]
    PageOutOfBounds { index: usize, total: usize },
    #[error("failed to render PDF page: {0}")]
    RenderFailed(String),
}

/// Safe wrapper over `poppler::Document` caching page dimensions in PDF points.
pub struct PdfDocument {
    doc: poppler::Document,
    page_sizes: Vec<(f64, f64)>,
}

impl PdfDocument {
    /// Opens a PDF from `path` using a properly percent-encoded `file://` URI.
    pub fn open(path: &Path) -> Result<Self, PdfError> {
        let uri = path_to_file_uri(path)?;
        let doc = poppler::Document::from_file(&uri, None).map_err(|err| PdfError::OpenFailed {
            path: path.to_path_buf(),
            reason: err.to_string(),
        })?;

        let count = usize::try_from(doc.n_pages()).unwrap_or(0);
        if count == 0 {
            return Err(PdfError::EmptyDocument(path.to_path_buf()));
        }

        let mut page_sizes = Vec::with_capacity(count);
        for idx in 0..count {
            let poppler_idx = i32::try_from(idx).unwrap_or(0);
            let page = doc.page(poppler_idx).ok_or(PdfError::PageOutOfBounds {
                index: idx,
                total: count,
            })?;
            page_sizes.push(page.size());
        }

        Ok(Self { doc, page_sizes })
    }

    /// Returns the total page count of the loaded PDF.
    pub fn page_count(&self) -> usize {
        self.page_sizes.len()
    }

    /// Returns `(width_pts, height_pts)` for `index`.
    pub fn page_dimensions(&self, index: usize) -> Option<(f64, f64)> {
        self.page_sizes.get(index).copied()
    }

    /// Returns the widest page width in PDF points across the document.
    pub fn max_page_width(&self) -> f64 {
        self.page_sizes
            .iter()
            .map(|(w, _)| *w)
            .fold(1.0_f64, f64::max)
    }

    /// Returns the tallest page height in PDF points across the document.
    pub fn max_page_height(&self) -> f64 {
        self.page_sizes
            .iter()
            .map(|(_, h)| *h)
            .fold(1.0_f64, f64::max)
    }

    /// Renders page `index` into a crisp HiDPI `cairo::ImageSurface` at `effective_scale`
    /// (`zoom * monitor_base_scale`).
    pub fn render_page(
        &self,
        index: usize,
        effective_scale: f64,
        scale_factor: i32,
    ) -> Result<CachedPage, PdfError> {
        let total = self.page_count();
        let (pts_w, pts_h) = self
            .page_dimensions(index)
            .ok_or(PdfError::PageOutOfBounds { index, total })?;

        let poppler_idx =
            i32::try_from(index).map_err(|_| PdfError::PageOutOfBounds { index, total })?;
        let page = self
            .doc
            .page(poppler_idx)
            .ok_or(PdfError::PageOutOfBounds { index, total })?;

        let scale = f64::from(scale_factor.max(1));
        let logical_width = (pts_w * effective_scale).max(1.0);
        let logical_height = (pts_h * effective_scale).max(1.0);

        let px_w = (logical_width * scale).ceil().clamp(1.0, 16384.0) as i32;
        let px_h = (logical_height * scale).ceil().clamp(1.0, 16384.0) as i32;

        let surface = cairo::ImageSurface::create(cairo::Format::ARgb32, px_w, px_h)
            .map_err(|err| PdfError::RenderFailed(err.to_string()))?;

        {
            let cr = cairo::Context::new(&surface)
                .map_err(|err| PdfError::RenderFailed(err.to_string()))?;

            // Paint solid white paper background so transparent PDFs stay readable in dark mode.
            cr.set_source_rgb(1.0, 1.0, 1.0);
            cr.paint()
                .map_err(|err| PdfError::RenderFailed(err.to_string()))?;

            cr.scale(effective_scale * scale, effective_scale * scale);
            page.render(&cr);
        }

        surface.flush();

        Ok(CachedPage {
            surface,
            logical_width,
            logical_height,
        })
    }
}

/// Converts a filesystem path into a percent-encoded `file://` URI suitable for `poppler-glib`.
pub fn path_to_file_uri(path: &Path) -> Result<String, PdfError> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .map_err(|err| PdfError::OpenFailed {
                path: path.to_path_buf(),
                reason: err.to_string(),
            })?
    };

    let canonical = std::fs::canonicalize(&abs).unwrap_or(abs);
    Ok(format_file_uri_bytes(
        canonical.as_os_str().as_encoded_bytes(),
    ))
}

/// Formats raw path bytes (Unix or Windows, including `\\?\` extended-length prefixes) into a
/// percent-encoded `file://` URI.
pub fn format_file_uri_bytes(raw: &[u8]) -> String {
    let stripped = if let Some(unc) = raw.strip_prefix(br"\\?\UNC\") {
        let mut unc_path = Vec::with_capacity(unc.len() + 2);
        unc_path.extend_from_slice(b"//");
        unc_path.extend_from_slice(unc);
        unc_path
    } else if let Some(rest) = raw.strip_prefix(br"\\?\") {
        rest.to_vec()
    } else {
        raw.to_vec()
    };

    let slashed: Vec<u8> = stripped
        .into_iter()
        .map(|b| if b == b'\\' { b'/' } else { b })
        .collect();

    let mut uri = String::from("file://");
    let rest_bytes: &[u8] =
        if slashed.len() >= 2 && slashed[0].is_ascii_alphabetic() && slashed[1] == b':' {
            uri.push('/');
            uri.push(slashed[0] as char);
            uri.push(':');
            &slashed[2..]
        } else if slashed.starts_with(b"//") {
            &slashed[2..]
        } else {
            if !slashed.starts_with(b"/") {
                uri.push('/');
            }
            &slashed
        };

    for &byte in rest_bytes {
        if is_unreserved_uri_path_byte(byte) {
            uri.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(uri, "%{byte:02X}");
        }
    }

    uri
}

/// String wrapper over `format_file_uri_bytes` for cross-platform URI tests.
#[cfg(test)]
pub fn format_file_uri_from_str(raw: &str) -> String {
    format_file_uri_bytes(raw.as_bytes())
}

fn is_unreserved_uri_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_spaces_symbols_and_unicode_in_file_uri() {
        assert_eq!(
            format_file_uri_from_str("/tmp/My Paper #1/résumé 100%.pdf"),
            "file:///tmp/My%20Paper%20%231/r%C3%A9sum%C3%A9%20100%25.pdf"
        );

        #[cfg(not(windows))]
        {
            let path = Path::new("/tmp/My Paper #1/résumé 100%.pdf");
            let uri = path_to_file_uri(path).expect("encode file uri");
            assert_eq!(
                uri,
                "file:///tmp/My%20Paper%20%231/r%C3%A9sum%C3%A9%20100%25.pdf"
            );
        }

        #[cfg(windows)]
        {
            let path = Path::new(r"C:\tmp\My Paper #1\résumé 100%.pdf");
            let uri = path_to_file_uri(path).expect("encode file uri");
            assert_eq!(
                uri,
                "file:///C:/tmp/My%20Paper%20%231/r%C3%A9sum%C3%A9%20100%25.pdf"
            );
        }
    }

    #[test]
    fn encodes_unix_and_windows_drive_and_unc_file_uris() {
        assert_eq!(
            format_file_uri_from_str("/home/user/my doc.pdf"),
            "file:///home/user/my%20doc.pdf"
        );
        assert_eq!(
            format_file_uri_from_str(r"C:\Users\my doc.pdf"),
            "file:///C:/Users/my%20doc.pdf"
        );
        assert_eq!(
            format_file_uri_from_str(r"\\?\C:\Users\paper.pdf"),
            "file:///C:/Users/paper.pdf"
        );
        assert_eq!(
            format_file_uri_from_str(r"\\?\UNC\fileserver\papers\main doc.pdf"),
            "file://fileserver/papers/main%20doc.pdf"
        );
    }

    #[test]
    fn rejects_nonexistent_pdf_cleanly() {
        let missing = Path::new("/nonexistent_texide_pdf/missing.pdf");
        let err = PdfDocument::open(missing);
        assert!(matches!(err, Err(PdfError::OpenFailed { .. })));
    }

    #[test]
    fn computes_physical_dpi_base_scale_for_hidpi_laptop_and_fallbacks() {
        // 14" 2880px panel at 2x Wayland scale -> 1440 logical px across 302 mm (~121.1 DPI).
        let (dpi, scale) = compute_monitor_base_scale(1440, 302);
        assert!((dpi - 121.1125).abs() < 0.05);
        assert!((scale - (dpi / 72.0)).abs() < 1e-6);

        // Missing or zero EDID dimensions -> 96 DPI fallback.
        let (fb_dpi, fb_scale) = compute_monitor_base_scale(1920, 0);
        assert!((fb_dpi - 96.0).abs() < 1e-6);
        assert!((fb_scale - (96.0 / 72.0)).abs() < 1e-6);

        let (neg_dpi, _) = compute_monitor_base_scale(-1, 300);
        assert!((neg_dpi - 96.0).abs() < 1e-6);

        // Bogus external monitor EDID (1920px in 160mm -> 304.8 DPI > 300) -> 96 DPI fallback.
        let (high_bogus, _) = compute_monitor_base_scale(1920, 160);
        assert!((high_bogus - 96.0).abs() < 1e-6);

        // Implausibly low DPI (1920px in 1200mm -> 40.6 DPI < 50) -> 96 DPI fallback.
        let (low_bogus, _) = compute_monitor_base_scale(1920, 1200);
        assert!((low_bogus - 96.0).abs() < 1e-6);
    }
}
