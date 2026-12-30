//! Pure-Rust computer vision and QR/barcode algorithms for scan splitting.
//!
//! Operates directly on `image::RgbImage` and `image::GrayImage` without any
//! native OpenCV or ZXing C++ bindings.

pub mod accelerator;
pub mod orb;
pub mod preprocess;
pub mod qr;
pub mod roi;
pub mod scan;
pub mod stamp;

pub use orb::{
    extract_orb, is_feature_match, match_orb_ransac, render_reference_preview_png,
    FeatureMatchResult, OrbKeypoint, ReferencePreview,
};
pub use preprocess::{
    adaptive_gaussian_threshold, clahe, compute_homography_4pt, invert_3x3, otsu_threshold,
    project_point, rgb_to_gray, warp_perspective_gray,
};
pub use qr::{
    decode_qr_image, detect_qrcodes, match_qr_texts, normalize_qr_text, order_qr_quad,
    qr_detect_confident, QrDetectDetails, QrScanCache,
};
pub use roi::{
    apply_roi, bounding_rect_f64, convex_hull, expand_roi, is_convex_quad, polygon_area,
    polygon_perimeter, scale_roi, Roi,
};
pub use stamp::{detect_red_stamp, StampDetectionResult};
