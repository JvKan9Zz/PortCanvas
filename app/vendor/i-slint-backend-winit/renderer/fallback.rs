// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! Automatic runtime fallback from OpenGL (FemtoVG) to the Slint Software renderer
//! when the host system lacks a working OpenGL 2.0+ / ES 2.0+ driver (e.g. Windows
//! GDI Generic OpenGL 1.1 without `glCreateShader`, RDP sessions, or missing GPU ICDs).

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use i_slint_core::platform::PlatformError;
use i_slint_core::renderer::Renderer;
use winit::event_loop::ActiveEventLoop;

use super::WinitCompatibleRenderer;
use super::femtovg::GlutinFemtoVGRenderer;
use super::sw::WinitSoftwareRenderer;

pub struct AutoFallbackRenderer {
    femtovg: Box<dyn WinitCompatibleRenderer>,
    software: Box<dyn WinitCompatibleRenderer>,
    use_software: AtomicBool,
}

impl AutoFallbackRenderer {
    pub fn new_suspended(
        shared_backend_data: &Rc<crate::SharedBackendData>,
    ) -> Result<Box<dyn WinitCompatibleRenderer>, PlatformError> {
        let software = WinitSoftwareRenderer::new_suspended(shared_backend_data)?;
        let femtovg = GlutinFemtoVGRenderer::new_suspended(shared_backend_data)?;
        Ok(Box::new(Self {
            femtovg,
            software,
            use_software: AtomicBool::new(false),
        }))
    }
}

impl WinitCompatibleRenderer for AutoFallbackRenderer {
    fn render(&self, window: &i_slint_core::api::Window) -> Result<(), PlatformError> {
        if self.use_software.load(Ordering::Acquire) {
            self.software.render(window)
        } else {
            self.femtovg.render(window)
        }
    }

    fn as_core_renderer(&self) -> &dyn Renderer {
        if self.use_software.load(Ordering::Acquire) {
            self.software.as_core_renderer()
        } else {
            self.femtovg.as_core_renderer()
        }
    }

    fn occluded(&self, occluded: bool) {
        if self.use_software.load(Ordering::Acquire) {
            self.software.occluded(occluded);
        } else {
            self.femtovg.occluded(occluded);
        }
    }

    fn suspend(&self) -> Result<(), PlatformError> {
        if self.use_software.load(Ordering::Acquire) {
            self.software.suspend()
        } else {
            self.femtovg.suspend()
        }
    }

    fn resume(
        &self,
        active_event_loop: &ActiveEventLoop,
        window_attributes: winit::window::WindowAttributes,
    ) -> Result<Arc<winit::window::Window>, PlatformError> {
        if self.use_software.load(Ordering::Acquire) {
            return self.software.resume(active_event_loop, window_attributes);
        }

        let force_fail = std::env::var_os("PORTCANVAS_FORCE_OPENGL_FAIL")
            .is_some_and(|v| !v.is_empty() && v != "0");
        let gl_result = if force_fail {
            Err(PlatformError::from(
                "Failed to initialize OpenGL driver: Could not locate glCreateShader symbol",
            ))
        } else {
            self.femtovg.resume(active_event_loop, window_attributes.clone())
        };

        match gl_result {
            Ok(window) => Ok(window),
            Err(gl_err) => {
                let reason = gl_err.to_string();
                eprintln!(
                    "slint winit: OpenGL renderer failed ({reason}); falling back to software renderer"
                );
                crate::record_software_fallback(reason);
                let _ = self.femtovg.suspend();
                if let Some(wa) = self.femtovg.as_core_renderer().window_adapter() {
                    self.software.as_core_renderer().set_window_adapter(&wa);
                }
                self.use_software.store(true, Ordering::Release);
                self.software.resume(active_event_loop, window_attributes)
            }
        }
    }
}
