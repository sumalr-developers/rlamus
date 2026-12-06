use imageproc::rect::Rect;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScreenshotRect {
    top: u32,
    left: u32,
    width: u32,
    height: u32,
}

impl From<Rect> for ScreenshotRect {
    fn from(value: Rect) -> Self {
        Self {
            top: value.top() as u32,
            left: value.left() as u32,
            width: value.width(),
            height: value.height(),
        }
    }
}
