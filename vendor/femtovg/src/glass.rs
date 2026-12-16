//! Cestbon 渲染线程的玻璃采样结果，按帧更新并限制记录数量。
use std::cell::RefCell;

/// 材质自身的几何和已平滑的背景适应结果。
#[derive(Clone, Copy, Debug, Default)]
pub struct GlassAppearance {
    /// 设备像素中的中心 x/y 和半宽/半高。
    pub bounds: [f32; 4],
    /// 0 为浅色表面，1 为深色表面。
    pub darkness: f32,
    /// 0 为平坦背景，1 为复杂背景。
    pub detail: f32,
    /// 下方背景的平均明度。
    pub luminance: f32,
    /// 低亮度区域占采样面积的比例。
    pub dark_fraction: f32,
    /// 下一帧仍需继续采样或平滑。
    pub animating: bool,
}
thread_local! {
    static RECENT: RefCell<Vec<GlassAppearance>> = const {RefCell::new(Vec::new())};
    static APPEARANCES: RefCell<Vec<GlassAppearance>> = const {RefCell::new(Vec::new())};
}
/// 取走当前帧的材质统计，调用方应在渲染结束后消费。
pub fn take_glass_appearances() -> Vec<GlassAppearance> {
    APPEARANCES.with(|items| std::mem::take(&mut *items.borrow_mut()))
}
/// 最近一次相同设备几何的背景统计，供阴影布局使用。
pub fn glass_appearance_at(bounds: [f32; 4]) -> Option<GlassAppearance> {
    RECENT.with(|items| {
        items
            .borrow()
            .iter()
            .find(|item| item.bounds.iter().zip(bounds).all(|(a, b)| (*a - b).abs() < 1.))
            .copied()
    })
}
pub(crate) fn publish(appearance: GlassAppearance) {
    RECENT.with(|items| {
        let mut items = items.borrow_mut();
        if let Some(index) = items.iter().position(|item| item.bounds == appearance.bounds) {
            items.remove(index);
        }
        if items.len() >= 32 {
            items.remove(0);
        }
        items.push(appearance);
    });
    APPEARANCES.with(|items| {
        let mut items = items.borrow_mut();
        if items.len() < 32 {
            items.push(appearance);
        }
    });
}
