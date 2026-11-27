use autobot_protocol::ir::{Rect, UiNode, VisualRef};

/// Pluggable v0.2 vision perception interface.
/// Visual detections are treated as uncertain evidence (never manufactured ground truth).
#[async_trait::async_trait]
pub trait VisionProvider: Send + Sync {
    async fn analyze_region(
        &self,
        visual: &VisualRef,
        crop: Option<Rect>,
    ) -> Result<Vec<UiNode>, String>;
}

pub struct DeferredVisionProvider;

#[async_trait::async_trait]
impl VisionProvider for DeferredVisionProvider {
    async fn analyze_region(
        &self,
        _visual: &VisualRef,
        _crop: Option<Rect>,
    ) -> Result<Vec<UiNode>, String> {
        Err("Local ML vision provider is deferred to v0.2; use on-demand `ui view` crops for visual inspection.".to_string())
    }
}
