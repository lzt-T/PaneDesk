use crate::drag_session::DragStartPayload;
use crate::renderer::GraphicsContext;
use crate::tray::{
    WM_APP_COMMAND, WM_APP_DRAG_CANCEL, WM_APP_DRAG_END, WM_APP_DRAG_MOVE, WM_APP_DRAG_START,
    WM_APP_REFRESH_ALL, WM_APP_REMOVE_FENCE, WM_APP_RENAME_FENCE,
};
use panedesk_core::grouping::{
    apply_custom_order, assign_entry_to_fence, cleanup_assignments_for_removed_fence,
    insert_entry_into_order, partition_desktop_entries, remove_entry_from_order,
    reorder_fence_entries,
};
use panedesk_core::model::{DesktopEntry, DisplayMonitorInfo, FenceConfig, FenceRect, IconSize};
use panedesk_core::storage::{
    apply_snapshot, build_display_signature, create_default_config, default_config_path,
    load_config, record_snapshot, reset_smart_desktop_layout, save_config_atomic,
};
use panedesk_win32::display::{enumerate_monitors, primary_work_area};
use panedesk_win32::shell_items::list_merged_desktop_entries;
use std::collections::HashMap;
use std::path::PathBuf;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SendMessageW};

/// 进程级共享状态，负责配置持久化、多屏快照、桌面合并缓存与虚拟分组。
pub struct AppState {
    pub gfx: GraphicsContext,
    pub config: AppConfigAlias,
    config_path: PathBuf,
    display_signature: String,
    host_hwnd: Option<HWND>,
    merged_desktop: Vec<DesktopEntry>,
    desktop_buckets: HashMap<String, Vec<DesktopEntry>>,
}

type AppConfigAlias = panedesk_core::model::AppConfig;

impl AppState {
    /// 初始化图形工厂、加载（或迁移）配置并构建首次桌面分组映射。
    pub fn new(gfx: GraphicsContext) -> Self {
        let config_path = default_config_path();
        let monitors = enumerate_monitors();
        let display_signature = build_display_signature(&monitors);
        let work_area = primary_work_area();
        let dpi = monitors.first().map(|m| m.dpi).unwrap_or(96);

        let mut config = load_config(&config_path, work_area, dpi)
            .unwrap_or_else(|_| create_default_config(work_area, dpi));
        if config.fences.is_empty() {
            config = create_default_config(work_area, dpi);
        }

        let _ = apply_snapshot(&mut config, &display_signature);
        let mut state = Self {
            gfx,
            config,
            config_path,
            display_signature,
            host_hwnd: None,
            merged_desktop: Vec::new(),
            desktop_buckets: HashMap::new(),
        };
        state.reload_desktop_cache();
        state.save();
        state
    }

    /// 重新枚举用户桌面与公共桌面并刷新虚拟分组桶。
    pub fn reload_desktop_cache(&mut self) {
        self.merged_desktop = list_merged_desktop_entries();
        self.rebuild_buckets();
    }

    /// 按当前配置与手动归类表重新划分桌面条目，并应用各盒自定义顺序。
    pub fn rebuild_buckets(&mut self) {
        let mut buckets = partition_desktop_entries(
            &self.merged_desktop,
            &self.config.fences,
            &self.config.desktop_assignments,
        );
        for (fence_id, entries) in &mut buckets {
            if let Some(order) = self.config.item_orders.get(fence_id) {
                apply_custom_order(entries, order);
            }
        }
        self.desktop_buckets = buckets;
    }

    /// 对指定盒子的条目列表应用持久化的自定义顺序。
    pub fn apply_order_for_fence(&self, fence_id: &str, entries: &mut [DesktopEntry]) {
        if let Some(order) = self.config.item_orders.get(fence_id) {
            apply_custom_order(entries, order);
        }
    }

    /// 返回指定桌面分组盒当前分得的条目列表。
    pub fn entries_for_desktop_group(&self, fence_id: &str) -> Vec<DesktopEntry> {
        self.desktop_buckets
            .get(fence_id)
            .cloned()
            .unwrap_or_default()
    }

    /// 绑定隐藏消息宿主窗口，供子窗口异步投递托盘级命令。
    pub fn set_host_hwnd(&mut self, hwnd: HWND) {
        self.host_hwnd = Some(hwnd);
    }

    /// 向宿主窗口投递异步命令。
    pub fn post_command(&self, cmd: usize) {
        if let Some(hwnd) = self.host_hwnd {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_COMMAND, WPARAM(cmd), LPARAM(0));
            }
        }
    }

    /// 异步请求刷新全部桌面分组盒。
    pub fn post_refresh_all(&self) {
        if let Some(hwnd) = self.host_hwnd {
            unsafe {
                let _ = PostMessageW(hwnd, WM_APP_REFRESH_ALL, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// 异步请求移除指定 ID 的盒子。
    pub fn post_remove_fence(&self, id: &str) {
        if let Some(hwnd) = self.host_hwnd {
            let boxed = Box::into_raw(Box::new(id.to_string()));
            unsafe {
                let _ = PostMessageW(
                    hwnd,
                    WM_APP_REMOVE_FENCE,
                    WPARAM(0),
                    LPARAM(boxed as isize),
                );
            }
        }
    }

    /// 异步请求重命名指定 ID 的盒子。
    pub fn post_rename_fence(&self, id: &str) {
        if let Some(hwnd) = self.host_hwnd {
            let boxed = Box::into_raw(Box::new(id.to_string()));
            unsafe {
                let _ = PostMessageW(
                    hwnd,
                    WM_APP_RENAME_FENCE,
                    WPARAM(0),
                    LPARAM(boxed as isize),
                );
            }
        }
    }

    /// 返回宿主窗口句柄（供调用方在释放 `RefCell` 借用后同步发消息）。
    pub fn host_hwnd(&self) -> Option<HWND> {
        self.host_hwnd
    }

    /// 同步通知宿主启动拖拽预览会话，返回当前位置是否可放置。
    pub fn send_drag_start_to(host: HWND, payload: DragStartPayload) -> bool {
        let boxed = Box::into_raw(Box::new(payload));
        let res = unsafe { SendMessageW(host, WM_APP_DRAG_START, WPARAM(0), LPARAM(boxed as isize)) };
        res.0 != 0
    }

    /// 同步通知宿主更新拖拽位置与高亮反馈，返回当前位置是否可放置。
    pub fn send_drag_move_to(host: HWND, screen_x: i32, screen_y: i32) -> bool {
        let res = unsafe {
            SendMessageW(
                host,
                WM_APP_DRAG_MOVE,
                WPARAM(screen_x as isize as usize),
                LPARAM(screen_y as isize),
            )
        };
        res.0 != 0
    }

    /// 异步通知宿主结束拖拽并在目标位置落盘。
    pub fn post_drag_end_to(host: HWND, screen_x: i32, screen_y: i32) {
        unsafe {
            let _ = PostMessageW(
                host,
                WM_APP_DRAG_END,
                WPARAM(screen_x as isize as usize),
                LPARAM(screen_y as isize),
            );
        }
    }

    /// 同步通知宿主取消当前拖拽并清除预览与高亮。
    pub fn send_drag_cancel_to(host: HWND) {
        unsafe {
            let _ = SendMessageW(host, WM_APP_DRAG_CANCEL, WPARAM(0), LPARAM(0));
        }
    }

    /// 更新指定盒子的位置与折叠状态，同步写入快照并保存。
    pub fn update_fence_geometry(&mut self, id: &str, rect: FenceRect, collapsed: bool) {
        if let Some(fence) = self.config.fences.iter_mut().find(|f| f.id == id) {
            fence.rect = rect;
            fence.collapsed = collapsed;
        }
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 更新指定盒子标题并保存。
    pub fn rename_fence(&mut self, id: &str, title: &str) {
        if let Some(fence) = self.config.fences.iter_mut().find(|f| f.id == id) {
            fence.title = title.to_string();
        }
        self.save();
    }

    /// 将指定桌面条目手动归类至目标桌面分组盒并重建分组桶。
    pub fn assign_desktop_item(&mut self, full_path: &str, target_fence_id: &str) {
        assign_entry_to_fence(&mut self.config.desktop_assignments, full_path, target_fence_id);
        self.rebuild_buckets();
        self.save();
    }

    /// 在同一盒子内重排图标顺序并持久化。
    pub fn reorder_fence_item(
        &mut self,
        fence_id: &str,
        current_paths: &[String],
        from_index: usize,
        target_index: usize,
        is_desktop_group: bool,
    ) -> bool {
        let changed = reorder_fence_entries(
            &mut self.config.item_orders,
            fence_id,
            current_paths,
            from_index,
            target_index,
        );
        if changed {
            if is_desktop_group {
                self.rebuild_buckets();
            }
            self.save();
        }
        changed
    }

    /// 在两个桌面分组盒之间移动条目，并按目标槽位更新双方自定义顺序。
    pub fn assign_desktop_item_at(
        &mut self,
        source_fence_id: &str,
        full_path: &str,
        target_fence_id: &str,
        target_paths: &[String],
        insert_index: Option<usize>,
    ) {
        assign_entry_to_fence(&mut self.config.desktop_assignments, full_path, target_fence_id);
        remove_entry_from_order(&mut self.config.item_orders, source_fence_id, full_path);
        insert_entry_into_order(
            &mut self.config.item_orders,
            target_fence_id,
            target_paths,
            full_path,
            insert_index,
        );
        self.rebuild_buckets();
        self.save();
    }

    /// 在真实文件跨盒移动成功后更新源/目标自定义顺序（必要时同步更新桌面归类）。
    #[allow(clippy::too_many_arguments)]
    pub fn update_order_after_transfer(
        &mut self,
        source_fence_id: &str,
        source_path: &str,
        target_fence_id: &str,
        target_paths: &[String],
        dest_path: &str,
        insert_index: Option<usize>,
        assign_desktop: bool,
    ) {
        if assign_desktop {
            assign_entry_to_fence(&mut self.config.desktop_assignments, dest_path, target_fence_id);
        }
        remove_entry_from_order(&mut self.config.item_orders, source_fence_id, source_path);
        insert_entry_into_order(
            &mut self.config.item_orders,
            target_fence_id,
            target_paths,
            dest_path,
            insert_index,
        );
        self.rebuild_buckets();
        self.save();
    }

    /// 切换全局显隐状态并保存。
    pub fn toggle_hidden_all(&mut self) -> bool {
        self.config.hidden_all = !self.config.hidden_all;
        self.save();
        self.config.hidden_all
    }

    /// 设置是否托管并隐藏 Windows 原生桌面图标。
    pub fn set_host_native_desktop(&mut self, enabled: bool) {
        self.config.host_native_desktop = enabled;
        self.save();
    }

    /// 返回当前全局图标尺寸档位。
    pub fn icon_size(&self) -> IconSize {
        self.config.icon_size
    }

    /// 更新全局图标尺寸档位并持久化；若档位未变化返回 `false`。
    pub fn set_icon_size(&mut self, size: IconSize) -> bool {
        if self.config.icon_size == size {
            return false;
        }
        self.config.icon_size = size;
        self.save();
        true
    }

    /// 新增盒子配置并刷新分组桶。
    pub fn add_fence_config(&mut self, cfg: FenceConfig) {
        self.config.fences.push(cfg);
        self.rebuild_buckets();
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 移除盒子配置并清理指向它的手动归类。
    pub fn remove_fence_config(&mut self, id: &str) -> bool {
        let is_group = self
            .config
            .fences
            .iter()
            .any(|f| f.id == id && f.is_desktop_group());
        let group_count = self
            .config
            .fences
            .iter()
            .filter(|f| f.is_desktop_group())
            .count();
        // 开启托管时至少保留一个桌面分组盒，避免所有桌面图标无处显示
        if is_group && self.config.host_native_desktop && group_count <= 1 {
            return false;
        }
        self.config.fences.retain(|f| f.id != id);
        self.config.item_orders.remove(id);
        cleanup_assignments_for_removed_fence(&mut self.config.desktop_assignments, id);
        self.rebuild_buckets();
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
        true
    }

    /// 重置为默认 3 盒智能分类布局（保留自定义文件夹映射盒）。
    pub fn reset_smart_groups(&mut self, work_area: FenceRect, dpi: u32) {
        reset_smart_desktop_layout(&mut self.config, work_area, dpi);
        self.reload_desktop_cache();
        record_snapshot(&mut self.config, &self.display_signature);
        self.save();
    }

    /// 当显示器拓扑改变时切换快照签名并尝试恢复旧布局。
    pub fn on_displays_changed(&mut self, monitors: &[DisplayMonitorInfo]) -> bool {
        let new_sig = build_display_signature(monitors);
        if new_sig == self.display_signature {
            return false;
        }
        record_snapshot(&mut self.config, &self.display_signature);
        self.display_signature = new_sig;
        let restored = apply_snapshot(&mut self.config, &self.display_signature);
        self.save();
        restored
    }

    fn save(&self) {
        let _ = save_config_atomic(&self.config_path, &self.config);
    }
}
