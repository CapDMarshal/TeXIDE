use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::pdf::cache::CachedPage;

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

    /// Renders page `index` into a crisp HiDPI `cairo::ImageSurface`.
    pub fn render_page(
        &self,
        index: usize,
        zoom: f64,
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
        let logical_width = (pts_w * zoom).max(1.0);
        let logical_height = (pts_h * zoom).max(1.0);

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

            cr.scale(zoom * scale, zoom * scale);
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
    let raw = canonical.as_os_str().as_encoded_bytes();

    let mut uri = String::from("file://");
    if !raw.starts_with(b"/") {
        uri.push('/');
    }

    for &byte in raw {
        if is_unreserved_uri_path_byte(byte) {
            uri.push(byte as char);
        } else {
            use std::fmt::Write;
            let _ = write!(uri, "%{byte:02X}");
        }
    }

    Ok(uri)
}

fn is_unreserved_uri_path_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_spaces_symbols_and_unicode_in_file_uri() {
        let path = Path::new("/tmp/My Paper #1/résumé 100%.pdf");
        let uri = path_to_file_uri(path).expect("encode file uri");
        assert_eq!(
            uri,
            "file:///tmp/My%20Paper%20%231/r%C3%A9sum%C3%A9%20100%25.pdf"
        );
    }

    #[test]
    fn rejects_nonexistent_pdf_cleanly() {
        let missing = Path::new("/nonexistent_texide_pdf/missing.pdf");
        let err = PdfDocument::open(missing);
        assert!(matches!(err, Err(PdfError::OpenFailed { .. })));
    }
}
