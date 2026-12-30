//! Test contexts the tests of gpui-fast's additions need beyond upstream's.

use crate::{CursorStyle, TestPlatform, Window};

impl TestPlatform {
    /// The cursor a window last set on the platform.
    pub(crate) fn active_cursor_style(&self) -> CursorStyle {
        *self.active_cursor.lock()
    }
}

impl Window {
    /// Marks this window as owning the pointer.
    ///
    /// The test platform reports a window as neither active nor hovered, and
    /// the frame-end cursor update writes the platform cursor only while the
    /// window owns the pointer: the active window on macOS, the hovered
    /// window elsewhere.
    pub(crate) fn set_owns_pointer(&mut self, owns: bool) {
        self.active.set(owns);
        self.hovered.set(owns);
    }
}

impl crate::TestAppContext {
    /// Creates a `TestAppContext` whose platform lays out and rasterizes text
    /// with the given text system rather than the no-op one.
    pub(crate) fn with_text_system(
        text_system: std::sync::Arc<dyn crate::PlatformTextSystem>,
    ) -> Self {
        let dispatcher = crate::TestDispatcher::new(0);
        let foreground_executor =
            crate::ForegroundExecutor::new(std::sync::Arc::new(dispatcher.clone()));
        let platform = TestPlatform::with_text_system(foreground_executor, text_system);
        Self::build_with_platform(dispatcher, None, platform)
    }
}
