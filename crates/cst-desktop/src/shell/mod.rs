pub mod exit_dialog;
pub(crate) mod floating_capture;
pub(crate) mod input_nav;
mod layout_view;
mod lifecycle;
mod menus;
mod modal_view;
mod navigation;
mod notifications;
pub mod overlays;
mod palette;
mod rename_view;
pub mod search_state;
pub mod sidebar;
mod sidebar_search;
mod sidebar_view;
mod startup;
mod surfaces;
mod title_failure_modal;
pub mod topbar;
mod view;
mod view_events;
pub mod window_bounds;
mod window_interaction;

pub use lifecycle::open_url_in_trusted_browser;

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use cst_client::{
    ChannelModeDto, ClientError, ClientHandle, ClientSnapshot, ContentSearchMatchDto,
    DesktopSettingsPatchDto, ExitCheckReport, RecentExportSummary, ThemeModeDto, UpdatePhaseDto,
    WorkspaceView,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, TransitionState, transition};
use gpui_kit::base::{ElementExt as _, FocusTrapElement as _};
use gpui_kit::component::Icon;
use gpui_kit::component::input::{Escape, Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyBinding, ParentElement, Pixels, Point, Render, SharedString, StatefulInteractiveElement,
    Styled, Subscription, Task, TestSupportExt, Window, WindowControlArea, div, px,
};

use crate::accessibility::A11yElementExt as _;
use crate::auth::account_view::{AccountView, AccountViewEvent};
use crate::auth::login_view::{LoginView, LoginViewEvent};
use crate::auth::missing_key::{
    MissingKeyModalState, render_missing_key_dialog, render_missing_key_dialog_inert,
};
use crate::background::{
    FrostedGlassSpec, ShaderFrameScheduler, SkyPreset, has_active_hardware_diagnostic,
    render_frosted_scrim, render_frosted_surface, render_sky_background_rounded,
};
use crate::insights::{InsightsView, InsightsViewEvent};
use crate::palette::{CommandPaletteEvent, CommandPaletteModal, PaletteCommandTarget, PaletteMode};
use crate::sessions::all_sessions::{AllSessionsEvent, AllSessionsView};
use crate::sessions::branch_tree::{BranchTreeEvent, BranchTreeView};
use crate::sessions::export_view::{ExportView, ExportViewEvent};
use crate::settings::update_dialog::{
    UpdateDialogInertSnapshot, UpdateDialogState, effective_release_notes, render_update_dialog,
    render_update_dialog_inert,
};
use crate::settings::{SettingsCategory, SettingsView, SettingsViewEvent};
use crate::shell::exit_dialog::{render_exit_confirm_dialog, render_exit_confirm_dialog_inert};
use crate::shell::overlays::{
    BannerCountdownState, BannerDeadline, render_top_notice_banner, render_web_active_lock_overlay,
    render_web_active_lock_overlay_inert, render_workspace_error_bar,
};
use crate::shell::search_state::{
    ExpandAction, SEARCH_PAGE_SIZE, SidebarSearchState, search_local_preloaded_sessions,
};
use crate::shell::sidebar::{
    CompletedUnreadTracker, ShellRoute, SidebarCallbacks, filter_recent_sidebar_sessions,
    render_sidebar, render_sidebar_exiting,
};
use crate::shell::title_failure_modal::{
    TitleFailureModalState, consume_pending_title_failures, render_title_failure_dialog,
    render_title_failure_dialog_inert,
};
use crate::shell::topbar::{TopbarCallbacks, render_topbar, render_window_caption_controls};
use crate::shell::window_bounds::{
    GEOMETRY_DEBOUNCE_MS, NormalBoundsTracker, ResolvedWindowGeometry, collect_app_displays,
};
use crate::theme::{
    DesktopPalette, DesktopThemeGlobal, FontLoadReport, apply_desktop_theme, apply_scale,
    cjk_inline_label, height, layout, motion, radius, scale, space,
};
use crate::tui::{TuiView, TuiViewEvent};
use crate::voice::missing_pack_modal::{
    MissingVoicePackModalState, render_missing_voice_pack_dialog,
    render_missing_voice_pack_dialog_inert,
};
use crate::workbench::composer::SlashNavigationTarget;
use crate::workbench::{WorkbenchEvent, WorkbenchView, render_home_brand_arcs};

fn viewport_is_narrow(window: &Window) -> Option<bool> {
    let viewport = window.viewport_size();
    (viewport.width > px(1.0) && viewport.height > px(1.0))
        .then(|| viewport.width < px(layout::COMPACT_SIDEBAR_BREAKPOINT_WIDTH))
}

gpui_kit::actions!(
    cst_shell,
    [
        ToggleSidebar,
        NewSession,
        OpenSettings,
        ToggleCommandPalette,
        ToggleQuickOpenPalette,
        FocusPrimaryInput,
        OpenModelPicker,
        DismissTopSurface,
        RequestAppExit
    ]
);

pub const SHELL_KEY_CONTEXT: &str = "CstAppShell";

pub fn register_shell_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-b", ToggleSidebar, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-n", NewSession, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-,", OpenSettings, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-p", ToggleCommandPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-o", ToggleQuickOpenPalette, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("ctrl-j", FocusPrimaryInput, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("alt-m", OpenModelPicker, Some(SHELL_KEY_CONTEXT)),
        KeyBinding::new("escape", DismissTopSurface, Some(SHELL_KEY_CONTEXT)),
    ]);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionSubView {
    #[default]
    Chat,
    Tree,
    Export,
}

struct ExitDialogModalState {
    report: ExitCheckReport,
    exiting: bool,
    prior_focus: Option<FocusHandle>,
}

struct WebSwitchConfirmState {
    prior_focus: Option<FocusHandle>,
    pen_dev: bool,
}

struct RenameSessionModalState {
    session_id: String,
    input: Entity<InputState>,
    prior_focus: Option<FocusHandle>,
}

#[derive(Clone)]
enum TopNoticeActionKind {
    UndoBranchSwitch {
        session_id: String,
        previous_leaf_id: String,
        selected_leaf_id: String,
    },
    OpenSavedCapture {
        capture_id: String,
    },
    SwitchCapturePresetHigh,
}

#[derive(Clone)]
struct SidebarBatchDeleteModalState {
    targets: Vec<String>,
    clear_batch_mode: bool,
    prior_focus: Option<FocusHandle>,
}

#[derive(Clone)]
struct TopNoticeAction {
    label: SharedString,
    kind: TopNoticeActionKind,
}

#[derive(Default)]
struct ClickOutsideGuard(Option<std::rc::Weak<std::cell::Cell<bool>>>);

impl gpui::Global for ClickOutsideGuard {}

pub(crate) fn keep_popover_open_on_mouse_down(
    event: &gpui::MouseDownEvent,
    window: &mut Window,
    cx: &mut App,
) {
    if !window.has_active_prompt()
        && matches!(
            event.button,
            gpui::MouseButton::Left | gpui::MouseButton::Right
        )
        && let Some(guard) = cx
            .default_global::<ClickOutsideGuard>()
            .0
            .as_ref()
            .and_then(std::rc::Weak::upgrade)
    {
        guard.set(true);
    }
}

pub struct AppShell {
    client: ClientHandle,
    snapshot: std::sync::Arc<ClientSnapshot>,
    theme_preference: ThemeModeDto,
    theme_saving: bool,
    pending_theme: Option<ThemeModeDto>,
    route: ShellRoute,
    session_subview: SessionSubView,
    route_history: Vec<(ShellRoute, SessionSubView, Option<String>)>,
    return_to_view: Option<WorkspaceView>,
    workbench: Entity<WorkbenchView>,
    tui_view: Entity<TuiView>,
    insights_view: Entity<InsightsView>,
    all_sessions_view: Entity<AllSessionsView>,
    branch_tree_view: Entity<BranchTreeView>,
    export_view: Entity<ExportView>,
    settings_view: Entity<SettingsView>,
    login_view: Entity<LoginView>,
    account_view: Entity<AccountView>,
    sidebar_search_input: Entity<InputState>,
    sidebar_search: SidebarSearchState,
    sidebar_search_debounce_task: Option<Task<()>>,
    sidebar_search_prefetch_title_task: Option<Task<()>>,
    sidebar_search_prefetch_content_task: Option<Task<()>>,
    search_selection_seq: u64,
    command_palette: Option<Entity<CommandPaletteModal>>,
    command_palette_sub: Option<Subscription>,
    recent_exports_cache: Vec<RecentExportSummary>,
    recent_exports_task: Option<Task<()>>,
    missing_key_modal: Option<MissingKeyModalState>,
    missing_voice_pack_modal: Option<MissingVoicePackModalState>,
    title_failure_modal: Option<TitleFailureModalState>,
    pending_return_session_id: Option<Option<String>>,
    startup_missing_key_checked: bool,
    update_dialog: UpdateDialogState,
    update_notes_markdown: crate::workbench::markdown_view::MarkdownStreamStore,
    update_dialog_render_count: std::cell::Cell<usize>,
    branch_summarizing_sessions: BTreeSet<String>,
    session_subview_prior_focus: Option<FocusHandle>,
    sidebar_collapsed: bool,
    auto_collapsed_narrow: bool,
    sidebar_viewport_narrow: bool,
    sidebar_save_task: Option<Task<()>>,
    sidebar_pending_save: Option<bool>,
    sidebar_batch_mode: bool,
    sidebar_selected_ids: BTreeSet<String>,
    completed_unread: CompletedUnreadTracker,
    sidebar_context_menu: Option<(String, Point<Pixels>)>,
    sidebar_menu_prior_focus: Option<FocusHandle>,
    sidebar_menu_focus: FocusHandle,
    sidebar_menu_idx: usize,
    sidebar_menu_kbd_active: bool,
    sidebar_menu_last_pointer: Option<Point<Pixels>>,
    sidebar_menu_tracker: crate::theme::kbd_focus::KbdDynamicBoundsTracker,
    rename_modal: Option<RenameSessionModalState>,
    sidebar_batch_delete_confirm: Option<SidebarBatchDeleteModalState>,
    sidebar_batch_delete_trap_focus: FocusHandle,
    sidebar_batch_delete_cancel_focus: FocusHandle,
    rename_trap_focus: FocusHandle,
    recent_drawer_open: bool,
    recent_drawer_prior_focus: Option<FocusHandle>,
    recent_btn_anchor_x: Rc<std::cell::Cell<f32>>,
    topbar_session_more_open: bool,
    topbar_session_more_prior_focus: Option<FocusHandle>,
    topbar_session_more_anchor_x: Rc<std::cell::Cell<f32>>,
    topbar_session_more_idx: usize,
    topbar_session_more_kbd_active: bool,
    topbar_session_more_last_pointer: Option<Point<Pixels>>,
    topbar_session_more_tracker: crate::theme::kbd_focus::KbdDynamicBoundsTracker,
    account_menu_open: bool,
    account_menu_prior_focus: Option<FocusHandle>,
    account_menu_idx: usize,
    account_menu_kbd_active: bool,
    account_menu_last_pointer: Option<Point<Pixels>>,
    account_menu_tracker: crate::theme::kbd_focus::KbdDynamicBoundsTracker,
    web_switch_confirm: Option<WebSwitchConfirmState>,
    web_switch_trap_focus: FocusHandle,
    web_switch_cancel_focus: FocusHandle,
    exit_dialog: Option<ExitDialogModalState>,
    exit_check_pending: bool,
    shutting_down: bool,
    web_transition_pending: bool,
    web_open_in_pen_dev: bool,
    web_lock_prior_focus: Option<FocusHandle>,
    missing_key_trap_focus: FocusHandle,
    missing_key_cancel_focus: FocusHandle,
    missing_voice_pack_trap_focus: FocusHandle,
    missing_voice_pack_cancel_focus: FocusHandle,
    title_failure_trap_focus: FocusHandle,
    title_failure_ok_focus: FocusHandle,
    title_failure_list_scroll: gpui::ScrollHandle,
    last_title_failure_seq: u64,
    voice_settings: cst_client::VoiceSettingsDto,
    observed_voice_settings_rev: Option<u64>,
    loading_voice_settings_rev: Option<u64>,
    voice_settings_req_seq: u64,
    voice_settings_refresh_task: Option<Task<()>>,
    pressed_voice_hotkey: Option<String>,
    update_trap_focus: FocusHandle,
    update_dismiss_focus: FocusHandle,
    workspace_error: Option<SharedString>,
    top_notice: Option<SharedString>,
    top_notice_warning: bool,
    top_notice_actions: Vec<TopNoticeAction>,
    observed_capture_rev: u64,
    active_overlay_requests: BTreeSet<String>,
    in_flight_capture_ids: BTreeSet<String>,
    locked_quick_targets: std::collections::VecDeque<(String, Option<cst_client::DraftKey>)>,
    floating_captures: Vec<floating_capture::FloatingCaptureEntry>,
    floating_demotion_in_flight: bool,
    last_floating_dock_snapshot: Option<floating_capture::FloatingDockExitSnapshot>,
    floating_dock_drag: floating_capture::FloatingDockDragState,
    floating_lightbox_index: Option<usize>,
    last_floating_lightbox: Option<crate::workbench::image_viewer::LightboxImageTarget>,
    floating_lightbox_prior_focus: Option<FocusHandle>,
    floating_lightbox_trap_focus: FocusHandle,
    floating_lightbox_close_focus: FocusHandle,
    error_banner_timer: BannerCountdownState,
    notice_banner_timer: BannerCountdownState,
    error_banner_focus: FocusHandle,
    notice_banner_focus: FocusHandle,
    notice_action_focuses: Vec<FocusHandle>,
    shader_scheduler: ShaderFrameScheduler,
    bounds_tracker: NormalBoundsTracker,
    cached_display_hint: Option<(gpui::DisplayId, String)>,
    last_observed_dpi_scale: Option<f32>,
    bounds_dirty_generation: u64,
    bounds_debounce_task: Option<Task<()>>,
    error_dismiss_task: Option<Task<()>>,
    notice_dismiss_task: Option<Task<()>>,
    allow_immediate_close: bool,
    root_focus: FocusHandle,
    sidebar_collapse_focus: FocusHandle,
    sidebar_new_focus: FocusHandle,
    sidebar_dashboard_focus: FocusHandle,
    sidebar_all_sessions_focus: FocusHandle,
    topbar_expand_focus: FocusHandle,
    topbar_recent_focus: FocusHandle,
    topbar_session_more_focus: FocusHandle,
    sidebar_account_focus: FocusHandle,
    sidebar_settings_focus: FocusHandle,
    topbar_account_focus: FocusHandle,
    topbar_settings_focus: FocusHandle,
    web_lock_trap_focus: FocusHandle,
    web_lock_switch_focus: FocusHandle,
    exit_trap_focus: FocusHandle,
    exit_cancel_focus: FocusHandle,
    exit_confirm_focus: FocusHandle,
    tooltip_overlay: Entity<motion::DesktopTooltips>,
    route_transition: motion::RouteTransition,
    view_mode_reveal: motion::SurfaceReveal,
    last_sky_time: f32,
    last_body_cache_key: Option<WorkspaceBodyCacheKey>,
    login_return_route: ShellRoute,
    sidebar_presence: TransitionState<f32>,
    account_presence: TransitionState<f32>,
    sidebar_menu_presence: TransitionState<f32>,
    last_sidebar_menu: Option<(String, Point<Pixels>)>,
    last_topbar_session_more_id: Option<String>,
    last_rename_title: Option<String>,
    last_sidebar_batch_delete_count: Option<usize>,
    last_missing_key: Option<MissingKeyModalState>,
    last_missing_voice_pack: Option<MissingVoicePackModalState>,
    last_title_failure: Option<TitleFailureModalState>,
    last_title_failure_scroll_y: Pixels,
    ai_rename_in_flight: BTreeSet<String>,
    ai_rename_semaphore: Arc<tokio::sync::Semaphore>,
    ai_rename_epoch_tx: tokio::sync::watch::Sender<u64>,
    last_update_dialog: Option<UpdateDialogInertSnapshot>,
    last_exit_dialog: Option<(ExitCheckReport, bool)>,
    banner_presence: TransitionState<f32>,
    last_banner: Option<(bool, bool, SharedString, Vec<SharedString>)>,
    tooltip_session: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for AppShell {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.root_focus.clone()
    }
}

impl AppShell {
    pub fn route(&self) -> ShellRoute {
        self.route
    }

    pub fn session_subview(&self) -> SessionSubView {
        self.session_subview
    }

    pub fn workbench(&self) -> &Entity<WorkbenchView> {
        &self.workbench
    }

    pub fn tui_view(&self) -> &Entity<TuiView> {
        &self.tui_view
    }

    pub fn all_sessions_view(&self) -> &Entity<AllSessionsView> {
        &self.all_sessions_view
    }

    pub fn branch_tree_view(&self) -> &Entity<BranchTreeView> {
        &self.branch_tree_view
    }

    pub fn export_view(&self) -> &Entity<ExportView> {
        &self.export_view
    }

    pub fn settings_view(&self) -> &Entity<SettingsView> {
        &self.settings_view
    }

    pub fn login_view(&self) -> &Entity<LoginView> {
        &self.login_view
    }

    pub fn account_view(&self) -> &Entity<AccountView> {
        &self.account_view
    }

    pub fn command_palette(&self) -> Option<&Entity<CommandPaletteModal>> {
        self.command_palette.as_ref()
    }

    pub fn client_snapshot(&self) -> &std::sync::Arc<ClientSnapshot> {
        &self.snapshot
    }

    pub fn update_dialog_render_count(&self) -> usize {
        self.update_dialog_render_count.get()
    }

    pub fn is_sidebar_collapsed(&self) -> bool {
        self.sidebar_collapsed
    }

    pub fn has_exit_dialog(&self) -> bool {
        self.exit_dialog.is_some()
    }

    pub fn workbench_welcome_stagger_done(&self, cx: &App) -> bool {
        self.workbench.read(cx).is_welcome_stagger_done()
    }
}

#[derive(Clone, Copy)]
struct ShellChrome {
    palette: DesktopPalette,
    transparency_enabled: bool,
    scale_factor: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct WorkspaceBodyCacheKey {
    snapshot_revision: u64,
    route: ShellRoute,
    session_subview: SessionSubView,
    active_view: WorkspaceView,
    active_session_id: Option<String>,
    sidebar_collapsed: bool,
    sky_time_bits: u32,
    dark_mode: bool,
    transparency_enabled: bool,
    scale_factor_bits: u32,
    window_active: bool,
    reduce_motion: bool,
    dock_dragging: bool,
    composer_drop_hovered: bool,
    branch_summarizing: bool,
}

struct WorkspaceFrame<'a> {
    shows_tui: bool,
    route_sample: motion::RouteTransitionSample,
    active_chat: bool,
    active_view: WorkspaceView,
    allow_body_cache: bool,
    sidebar: SidebarFrame<'a>,
}

struct SidebarFrame<'a> {
    active_session_id: Option<&'a str>,
    sessions: Vec<cst_client::SessionSummary>,
    account_label: SharedString,
    account_initial: SharedString,
}

#[derive(Clone, Copy)]
struct SidebarLayoutState {
    chrome: ShellChrome,
    progress: f32,
    open: bool,
}

#[derive(Clone, Copy)]
struct PopoverFrame<'a> {
    web_locked: bool,
    viewport_size: gpui::Size<Pixels>,
    active_session_id: &'a Option<String>,
    active_chat: bool,
}

struct ModalStackFrame {
    kbd_style: cst_client::KeyboardFocusStyleDto,
    web_locked: bool,
    mono_family: SharedString,
}

type ShellRoot = gpui_kit::base::ObservedElement<gpui::Stateful<gpui::Div>>;
