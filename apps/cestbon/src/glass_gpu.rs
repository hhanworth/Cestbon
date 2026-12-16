//! 在 Slint 的背景绘制阶段启用玻璃材质，前景文字与按钮随后正常绘制。
use crate::AppWindow;
use i_slint_renderer_femtovg::{GlassMaterial, set_glass_material, take_glass_appearances};
use slint::{ComponentHandle, GraphicsAPI, RenderingState};

pub fn install(ui: &AppWindow) {
    if !ui.get_glass_supported() {
        return;
    }
    let weak = ui.as_weak();
    let repaint = slint::Timer::default();
    let result = ui.window().set_rendering_notifier(move |state, api| {
        let native_gl = matches!(api, GraphicsAPI::NativeOpenGL { .. });
        match state {
            RenderingState::RenderingSetup => {
                if let Some(ui) = weak.upgrade() {
                    ui.set_native_glass(native_gl);
                }
                if native_gl {
                    tracing::info!("GPU 背景玻璃材质已启用");
                }
            }
            RenderingState::BeforeRendering => {
                let material = weak.upgrade().and_then(|ui| {
                    (native_gl && !ui.get_reduced_transparency()).then(|| GlassMaterial {
                        blur_range: [16., 26.],
                        dark: !ui.get_light_theme(),
                        reduced_motion: ui.get_reduced_motion(),
                    })
                });
                set_glass_material(material);
            }
            RenderingState::AfterRendering => {
                if let Some(ui) = weak.upgrade() {
                    let scale = ui.window().scale_factor();
                    let samples = take_glass_appearances();
                    let height = ui.window().size().height as f32 / scale;
                    for sample in &samples {
                        let half_height = sample.bounds[3] / scale;
                        let center_y = sample.bounds[1] / scale;
                        if (half_height - 27.).abs() < 1. && (center_y - (height - 46.)).abs() < 2.
                        {
                            ui.set_dock_glass_darkness(sample.darkness);
                            ui.set_dock_glass_detail(sample.detail);
                        }
                        if (half_height - 18.).abs() < 1. && center_y < 60. {
                            ui.set_toolbar_glass_darkness(sample.darkness);
                        }
                    }
                    if samples.iter().any(|sample| sample.animating) {
                        let weak = ui.as_weak();
                        repaint.start(
                            slint::TimerMode::SingleShot,
                            std::time::Duration::from_millis(16),
                            move || {
                                if let Some(ui) = weak.upgrade() {
                                    ui.window().request_redraw();
                                }
                            },
                        );
                    }
                }
            }
            RenderingState::RenderingTeardown => set_glass_material(None),
            _ => {}
        }
    });
    if let Err(error) = result {
        tracing::warn!(%error, "渲染通知不可用，保留基础材质");
    }
}
