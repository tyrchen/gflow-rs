//! The start frame's centred crop box sent with an image-to-video request.

use serde_json::{Number, Value};

use crate::rpc::VideoAspect;

/// `[top, left, bottom, right]` as fractions of the source frame.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropBox(pub [f64; 4]);

impl CropBox {
    /// The wire form: rounded to six places, `0` sent as `null` and `1` as the integer `1`.
    #[must_use]
    pub fn to_wire(&self) -> Value {
        Value::Array(
            self.0
                .iter()
                .map(|v| {
                    let rounded = (v * 1e6).round() / 1e6;
                    if rounded == 0.0 {
                        Value::Null
                    } else if (rounded - 1.0).abs() < f64::EPSILON {
                        Value::from(1)
                    } else {
                        Number::from_f64(rounded).map_or(Value::Null, Value::Number)
                    }
                })
                .collect(),
        )
    }
}

/// The centred crop of a `width` × `height` frame to the video aspect.
///
/// ```
/// use gflow_wire::{centred_crop, rpc::VideoAspect};
/// let wire = centred_crop(1200, 630, VideoAspect::Landscape).to_wire();
/// assert_eq!(wire, serde_json::json!([null, 0.033333, 1, 0.966667]));
/// ```
#[must_use]
pub fn centred_crop(width: u32, height: u32, aspect: VideoAspect) -> CropBox {
    let target = match aspect {
        VideoAspect::Portrait => 9.0 / 16.0,
        VideoAspect::Landscape => 16.0 / 9.0,
    };
    let source = f64::from(width) / f64::from(height.max(1));
    if source > target {
        let f = target / source;
        CropBox([0.0, f64::midpoint(1.0, -f), 1.0, f64::midpoint(1.0, f)])
    } else {
        let f = source / target;
        CropBox([f64::midpoint(1.0, -f), 0.0, f64::midpoint(1.0, f), 1.0])
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn test_should_crop_tall_frame_into_portrait_without_cutting() {
        assert_eq!(
            centred_crop(720, 1280, VideoAspect::Portrait).to_wire(),
            json!([null, null, 1, 1])
        );
    }

    #[test]
    fn test_should_crop_square_frame_into_landscape_vertically() {
        assert_eq!(
            centred_crop(1000, 1000, VideoAspect::Landscape).to_wire(),
            json!([0.21875, null, 0.78125, 1])
        );
    }
}
