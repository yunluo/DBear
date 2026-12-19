//! The app's own loading spinner: identical to gpui-kit's, but capped at 20 fps.
//!
//! gpui-kit's `Spinner` animates at the display refresh rate, and every animation frame calls
//! `cx.notify(current_view)` — in the object tree that means every expanded row is rebuilt per
//! display frame while a library or connection loads. A spinner is a rotation hint, not data:
//! 20 fps stays smooth while the hosting view redraws five to seven times less often
//! (spinner 动画帧每帧全量重建树行的源头). Keep the `gpui_kit` component for everything else.

use gpui::{
    Animation, AnimationExt as _, App, Hsla, IntoElement, ParentElement, RenderOnce, Styled,
    Transformation, Window, div, ease_in_out, percentage, prelude::FluentBuilder as _,
};
use gpui_kit::component::{Icon, IconName, Sizable, Size};
use std::time::Duration;

/// The animation frame rate cap shared by every spinner in the app.
const SPINNER_MAX_FPS: f32 = 20.0;

/// A cycling loading spinner, animating at [`SPINNER_MAX_FPS`].
#[derive(IntoElement)]
pub(crate) struct Spinner {
    size: Size,
    icon: Icon,
    speed: Duration,
    easing: Box<dyn Fn(f32) -> f32>,
    color: Option<Hsla>,
}

impl Spinner {
    /// Create a new loading spinner (same defaults as the gpui-kit one).
    pub(crate) fn new() -> Self {
        Self {
            size: Size::Medium,
            speed: Duration::from_secs_f64(0.8),
            easing: Box::new(ease_in_out),
            icon: Icon::new(IconName::Loader),
            color: None,
        }
    }

    /// Set a specific icon for the spinner.
    #[allow(dead_code)]
    pub(crate) fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = icon.into();
        self
    }

    /// Set the icon color.
    pub(crate) fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }
}

impl Sizable for Spinner {
    fn with_size(mut self, size: impl Into<Size>) -> Self {
        self.size = size.into();
        self
    }
}

impl RenderOnce for Spinner {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        div().child(
            self.icon
                .with_size(self.size)
                .when_some(self.color, |this, color| this.text_color(color))
                .with_animation(
                    "circle",
                    // `with_max_fps` switches the animation to timer-driven frames, so a
                    // spinner no longer re-renders its view on every display frame.
                    Animation::new(self.speed)
                        .repeat()
                        .with_easing(self.easing)
                        .with_max_fps(SPINNER_MAX_FPS),
                    |this, delta| this.transform(Transformation::rotate(percentage(delta))),
                ),
        )
    }
}
