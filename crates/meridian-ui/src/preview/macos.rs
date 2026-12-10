use block2::RcBlock;
use egui::ColorImage;
use objc2::{AnyThread, rc::autoreleasepool};
use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGPDFBox, CGPDFDocument, CGPDFPage,
};
use objc2_foundation::{NSError, NSURL};
use objc2_quick_look_thumbnailing::{
    QLThumbnailGenerationRequest, QLThumbnailGenerationRequestRepresentationTypes,
    QLThumbnailGenerator, QLThumbnailRepresentation,
};
use std::{path::Path, sync::Mutex, time::Duration};
use tokio::sync::oneshot;

use super::MAX_PREVIEW_SIDE;

pub(super) fn pdf(bytes: &[u8], index: usize) -> Result<(ColorImage, usize), &'static str> {
    const INVALID: &str = "This PDF is damaged or its page could not be rendered.";
    let data = CFData::from_bytes(bytes);
    let provider = CGDataProvider::with_cf_data(Some(&data)).ok_or(INVALID)?;
    let document = CGPDFDocument::with_provider(Some(&provider)).ok_or(INVALID)?;
    if !CGPDFDocument::is_unlocked(Some(&document)) {
        return Err("This PDF is password protected.");
    }
    let count = CGPDFDocument::number_of_pages(Some(&document));
    let page = CGPDFDocument::page(Some(&document), index + 1).ok_or(INVALID)?;
    let crop = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
    let (mut width, mut height) = (crop.size.width, crop.size.height);
    if CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90 {
        std::mem::swap(&mut width, &mut height);
    }
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return Err(INVALID);
    }
    let size = f64::from(MAX_PREVIEW_SIDE);
    let w = (width / width.max(height) * size).round().max(1.0) as usize;
    let h = (height / width.max(height) * size).round().max(1.0) as usize;
    let (sx, sy) = (w as f64 / width, h as f64 / height);
    if !sx.is_finite() || !sy.is_finite() {
        return Err(INVALID);
    }
    let pixels = raster(w, h, |ctx, bounds| {
        CGContext::set_rgb_fill_color(Some(ctx), 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(Some(ctx), bounds);
        // Drawing transforms center a small page instead of scaling it up.
        // Map it in page points, then scale the entire page to the bitmap.
        CGContext::scale_ctm(Some(ctx), sx, sy);
        let page_bounds = CGRect::new(CGPoint::ZERO, CGSize::new(width, height));
        let transform =
            CGPDFPage::drawing_transform(Some(&page), CGPDFBox::CropBox, page_bounds, 0, true);
        CGContext::concat_ctm(Some(ctx), transform);
        CGContext::clip_to_rect(Some(ctx), crop);
        CGContext::draw_pdf_page(Some(ctx), Some(&page));
    })
    .ok_or(INVALID)?;
    Ok((pixels, count))
}

pub(super) fn thumbnail(
    name: &str,
    bytes: &[u8],
    max_side: u32,
    cancelled: &mut oneshot::Receiver<()>,
) -> Option<ColorImage> {
    let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    // Use content previews for document and image formats, not launchable files or archives.
    if !super::native_image(name)
        && !matches!(
            ext.as_str(),
            "doc"
                | "docx"
                | "xls"
                | "xlsx"
                | "ppt"
                | "pptx"
                | "odt"
                | "ods"
                | "odp"
                | "pages"
                | "numbers"
                | "key"
                | "rtf"
                | "epub"
        )
    {
        return None;
    }
    let dir = tempfile::tempdir().ok()?;
    let path = dir.path().join(format!("preview.{ext}"));
    std::fs::write(&path, bytes).ok()?;
    autoreleasepool(|_| {
        let url = NSURL::from_file_path(&path)?;
        let side = f64::from(max_side);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .ok()?;
        let (send, receive) = oneshot::channel();
        let send = Mutex::new(Some(send));
        let completion = RcBlock::new(
            move |preview: *mut QLThumbnailRepresentation, _: *mut NSError| {
                let Some(send) = send.lock().ok().and_then(|mut send| send.take()) else {
                    return;
                };
                if send.is_closed() {
                    return;
                }
                // SAFETY: Quick Look owns a valid representation for this callback, and a null
                // pointer simply yields no image. The object is not retained past the callback.
                let pixels = unsafe { preview.as_ref().map(|preview| preview.CGImage()) }.and_then(
                    |image| {
                        let w = CGImage::width(Some(&image));
                        let h = CGImage::height(Some(&image));
                        if w.max(h) > max_side as usize {
                            return None;
                        }
                        raster(w, h, |ctx, rect| {
                            CGContext::draw_image(Some(ctx), rect, Some(&image))
                        })
                    },
                );
                let _ = send.send(pixels);
            },
        );
        // SAFETY: the generator, request, URL, and heap completion block stay alive until
        // completion or cancellation, and the request is cancelled before they drop on timeout.
        unsafe {
            let generator = QLThumbnailGenerator::sharedGenerator();
            let request =
                QLThumbnailGenerationRequest::initWithFileAtURL_size_scale_representationTypes(
                    QLThumbnailGenerationRequest::alloc(),
                    &url,
                    CGSize::new(side, side),
                    1.0,
                    QLThumbnailGenerationRequestRepresentationTypes::Thumbnail,
                );
            generator.generateBestRepresentationForRequest_completionHandler(&request, &completion);
            let result = runtime.block_on(async {
                tokio::select! {
                    _ = cancelled => None,
                    result = tokio::time::timeout(Duration::from_secs(5), receive) => {
                        result.ok().and_then(Result::ok)
                    }
                }
            });
            if result.is_none() {
                generator.cancelRequest(&request);
            }
            result.flatten()
        }
    })
}

pub(crate) fn raster(
    w: usize,
    h: usize,
    draw: impl FnOnce(&CGContext, CGRect),
) -> Option<ColorImage> {
    let max = MAX_PREVIEW_SIDE as usize;
    if !(1..=max).contains(&w) || !(1..=max).contains(&h) {
        return None;
    }
    let mut rgba = vec![0u8; 4 * w * h];
    let space = CGColorSpace::new_device_rgb()?;
    // SAFETY: `rgba` is exactly the tightly packed buffer described by the width, height,
    // bits-per-pixel, and stride arguments; it outlives the context, which drops before reads.
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            w,
            h,
            8,
            w * 4,
            Some(&space),
            CGImageAlphaInfo::PremultipliedLast.0,
        )
    }?;
    draw(
        &context,
        CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, h as f64)),
    );
    drop(context);
    Some(ColorImage::from_rgba_premultiplied([w, h], &rgba))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Color32;

    #[test]
    fn pdf_raster_fills_the_page_and_applies_rotation() {
        let bytes = meridian_testkit::two_page_pdf();
        let (first, count) = pdf(&bytes, 0).unwrap();
        assert_eq!(count, 2);
        assert_eq!(first.size, [1536, 2048]);
        let pixel = |image: &ColorImage, x: usize, y: usize| image.pixels[y * image.width() + x];
        assert_eq!(pixel(&first, 614, 450), Color32::RED);
        assert_eq!(pixel(&first, 614, 1598), Color32::WHITE);

        let (second, count) = pdf(&bytes, 1).unwrap();
        assert_eq!(count, 2);
        assert_eq!(second.size, [1536, 2048]);
        assert_eq!(pixel(&second, 440, 1024), Color32::BLUE);
        assert_eq!(pixel(&second, 1280, 1024), Color32::WHITE);
        assert!(pdf(&bytes, 2).is_err());
        assert!(pdf(b"%PDF-1.4\nnot a PDF", 0).is_err());
    }
}
