mod charts;
mod composition;
mod format;
mod overview;
mod session;
mod widgets;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{Datelike, Local, NaiveDate};
use cst_client::{ClientHandle, ContextInsightsOverviewDto, ContextInsightsSessionDto};
use gpui::{FocusHandle, ScrollHandle, Task};
use gpui_kit::assets::IconName;
use gpui_kit::base::motion::{Transition, transition};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ElementExt as _, Icon};
use gpui_kit::{
    AppContext as _, Context, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, TestSupportExt, Window,
    div, px,
};

pub use format::{InsightsTopic, InsightsViewEvent};

use charts::{ActivityHeatmapView, DailyTrendChartView, DnaStripView, EvolutionChartView};
use format::{
    BreakdownView, DatePreset, EvoMode, HeatMetric, InsightColors, MAX_CALENDAR_YEAR,
    MIN_CALENDAR_YEAR, SessionSort, StepFilter, TrendMetric, build_calendar_cells, fmt_span,
    fmt_ymd_slash, parse_valid_ymd, parse_valid_ymd_date, shift_calendar_month,
};
use widgets::render_insights_skeleton;

use crate::accessibility::A11yElementExt as _;
use crate::theme::motion::PointerFlag;
use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};
use crate::theme::{
    DesktopThemeGlobal, apply_scale, cjk_inline_label, height, icon, layout, motion, radius, scale,
    space,
};

pub struct InsightsView {
    client: ClientHandle,
    topic: InsightsTopic,
    tab_slide: motion::PageSlide,
    tab_bar_left: Rc<Cell<f32>>,
    tab_rects: Rc<RefCell<[(f32, f32); 3]>>,
    tab_measured: Rc<Cell<bool>>,
    preset: DatePreset,
    resolved_preset_day: NaiveDate,
    resolved_preset_bounds: (Option<String>, Option<String>),
    custom_from: Option<String>,
    custom_to: Option<String>,
    until_now: bool,
    selected_date: Option<String>,
    // 日期浮层草稿与已应用查询严格隔离，取消/Esc 绝不改动已应用范围（R5-P1-03）。
    draft_from: String,
    draft_to: String,
    draft_until_now: bool,
    cal_year: i32,
    cal_month: u32,
    cal_slide: motion::PageSlide,
    date_menu_open: bool,
    date_input_error: Option<SharedString>,
    date_from_input: Entity<InputState>,
    date_to_input: Entity<InputState>,
    date_trigger_focus: FocusHandle,
    tab_focus: [FocusHandle; 3],
    open_chat_focus: FocusHandle,
    session_picker_open: bool,
    session_picker_focus: FocusHandle,
    session_picker_menu_focus: FocusHandle,
    session_picker_focus_idx: usize,
    branch_picker_open: bool,
    branch_picker_focus: FocusHandle,
    branch_picker_menu_focus: FocusHandle,
    branch_picker_focus_idx: usize,
    control_focus: RefCell<HashMap<String, FocusHandle>>,
    cal_day_focus: RefCell<HashMap<String, FocusHandle>>,
    overview_item_focus: RefCell<HashMap<String, FocusHandle>>,
    session_item_focus: RefCell<HashMap<String, FocusHandle>>,
    trend_metric: TrendMetric,
    heat_metric: HeatMetric,
    session_sort: SessionSort,
    evo_mode: EvoMode,
    breakdown_view: BreakdownView,
    step_filter: StepFilter,
    ctx_view_reveal: motion::SurfaceReveal,
    step_list_reveal: motion::SurfaceReveal,
    daily_trend_chart: Entity<DailyTrendChartView>,
    activity_heatmap: Entity<ActivityHeatmapView>,
    evolution_chart: Entity<EvolutionChartView>,
    dna_strip: Entity<DnaStripView>,
    hovered_oa_model: Option<String>,
    hovered_quality: Option<String>,
    hovered_tok_cat: Option<String>,
    hovered_time_seg: Option<String>,
    hovered_cap_key: Option<String>,
    hovered_session_time: Option<String>,
    hovered_dna_idx: Option<usize>,
    dna_strip_hover: Option<usize>,
    dna_row_hover: Option<usize>,
    expanded_models: BTreeSet<String>,
    expanded_groups: BTreeSet<String>,
    expanded_steps: BTreeSet<(String, Option<String>, String)>,
    search_input: Entity<InputState>,
    search_query: String,
    search_gen: u64,
    search_task: Option<Task<()>>,
    remote_search_hits: Option<(String, BTreeSet<String>)>,
    remote_search_ver: u64,
    overview_gen: u64,
    overview_version: u64,
    loaded_overview_range_key: Option<String>,
    overview: Option<Arc<ContextInsightsOverviewDto>>,
    cached_session_order: (u64, String, u64, SessionSort, Vec<usize>),
    overview_loading: bool,
    overview_load_started_at: Instant,
    overview_enter_at: Option<Instant>,
    overview_error: Option<SharedString>,
    overview_task: Option<Task<()>>,
    direct_session_pin: bool,
    selected_session_id: Option<String>,
    explicit_leaf_id: Option<String>,
    resolved_leaf_id: Option<String>,
    session_gen: u64,
    session_detail_version: u64,
    cached_step_filter: (u64, StepFilter, usize, usize, usize, Vec<usize>),
    in_flight_session_key: Option<(String, Option<String>)>,
    loaded_session_key: Option<(String, Option<String>)>,
    session_detail: Option<Arc<ContextInsightsSessionDto>>,
    session_loading: bool,
    session_load_started_at: Instant,
    session_enter_at: Option<Instant>,
    session_error: Option<SharedString>,
    session_task: Option<Task<()>>,
    expand_all_models_list: bool,
    expand_all_sessions_list: bool,
    expand_all_tools_list: bool,
    expand_all_nested_list: bool,
    expand_all_runbooks_list: bool,
    expand_all_skills_list: bool,
    expand_all_steps_list: bool,
    expand_all_dna_list: bool,
    expand_all_session_tools_list: bool,
    scroll_handle: ScrollHandle,
    smooth_scroll: SmoothWheelController,
    session_picker_scroll: ScrollHandle,
    session_picker_smooth: SmoothWheelController,
    branch_picker_scroll: ScrollHandle,
    branch_picker_smooth: SmoothWheelController,
    _subs: Vec<Subscription>,
}

impl EventEmitter<InsightsViewEvent> for InsightsView {}

impl InsightsView {
    pub fn new(client: ClientHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索标题、消息或模型"));
        let date_from_input = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY/MM/DD"));
        let date_to_input = cx.new(|cx| InputState::new(window, cx).placeholder("YYYY/MM/DD"));
        let sub_search = cx.subscribe_in(
            &search_input,
            window,
            |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.search_query = input.read(cx).value().to_string();
                    this.schedule_fulltext_search(cx);
                    cx.notify();
                }
            },
        );
        let sub_from = cx.subscribe_in(
            &date_from_input,
            window,
            |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let raw = input.read(cx).value().trim().to_owned();
                    this.draft_from = parse_valid_ymd(&raw).unwrap_or(raw);
                    if let Some(d) = parse_valid_ymd_date(&this.draft_from) {
                        if this.cal_year != d.year() || this.cal_month != d.month() {
                            this.cal_day_focus.borrow_mut().clear();
                        }
                        this.cal_year = d.year();
                        this.cal_month = d.month();
                    }
                    cx.notify();
                }
            },
        );
        let sub_to = cx.subscribe_in(
            &date_to_input,
            window,
            |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let raw = input.read(cx).value().trim().to_owned();
                    this.draft_to = parse_valid_ymd(&raw).unwrap_or(raw);
                    if !this.draft_to.is_empty() {
                        this.draft_until_now = false;
                    }
                    if let Some(d) = parse_valid_ymd_date(&this.draft_to) {
                        if this.cal_year != d.year() || this.cal_month != d.month() {
                            this.cal_day_focus.borrow_mut().clear();
                        }
                        this.cal_year = d.year();
                        this.cal_month = d.month();
                    }
                    cx.notify();
                }
            },
        );
        let mut expanded_groups = BTreeSet::new();
        expanded_groups.insert("system".to_owned());
        expanded_groups.insert("hooks".to_owned());
        let today = Local::now().date_naive();
        let weak_self = cx.weak_entity();
        let daily_trend_chart = cx.new(|_| DailyTrendChartView::new());
        let weak_heat = weak_self.clone();
        let activity_heatmap = cx.new(|cx| {
            ActivityHeatmapView::new(
                move |date_ymd, cx| {
                    let _ = weak_heat.update(cx, |this, cx| {
                        if this.selected_date.as_deref() == Some(date_ymd.as_str()) {
                            this.selected_date = None;
                        } else {
                            this.selected_date = Some(date_ymd);
                        }
                        this.refresh_overview(cx);
                    });
                },
                cx,
            )
        });
        let evolution_chart = cx.new(|_| EvolutionChartView::new());
        let weak_dna = weak_self;
        let dna_strip = cx.new(|_| {
            DnaStripView::new(move |idx, cx| {
                let _ = weak_dna.update(cx, |this, cx| {
                    this.dna_strip_hover = idx;
                    let next = this.dna_row_hover.or(this.dna_strip_hover);
                    if this.breakdown_view == BreakdownView::Dna && this.hovered_dna_idx != next {
                        this.hovered_dna_idx = next;
                        cx.notify();
                    }
                });
            })
        });

        Self {
            client,
            topic: InsightsTopic::Overview,
            tab_slide: motion::PageSlide::default(),
            tab_bar_left: Rc::new(Cell::new(0.0)),
            tab_rects: Rc::new(RefCell::new([(0.0, 0.0); 3])),
            tab_measured: Rc::new(Cell::new(false)),
            preset: DatePreset::Day30,
            resolved_preset_day: today,
            resolved_preset_bounds: DatePreset::Day30.resolve_bounds_for(today),
            custom_from: None,
            custom_to: None,
            until_now: true,
            selected_date: None,
            draft_from: String::new(),
            draft_to: String::new(),
            draft_until_now: true,
            cal_year: today.year().clamp(MIN_CALENDAR_YEAR, MAX_CALENDAR_YEAR),
            cal_month: today.month(),
            cal_slide: motion::PageSlide::default(),
            date_menu_open: false,
            date_input_error: None,
            date_from_input,
            date_to_input,
            date_trigger_focus: cx.focus_handle().tab_stop(true),
            tab_focus: [
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
                cx.focus_handle().tab_stop(true),
            ],
            open_chat_focus: cx.focus_handle().tab_stop(true),
            session_picker_open: false,
            session_picker_focus: cx.focus_handle().tab_stop(true),
            session_picker_menu_focus: cx.focus_handle().tab_stop(true),
            session_picker_focus_idx: 0,
            branch_picker_open: false,
            branch_picker_focus: cx.focus_handle().tab_stop(true),
            branch_picker_menu_focus: cx.focus_handle().tab_stop(true),
            branch_picker_focus_idx: 0,
            control_focus: RefCell::new(HashMap::new()),
            cal_day_focus: RefCell::new(HashMap::new()),
            overview_item_focus: RefCell::new(HashMap::new()),
            session_item_focus: RefCell::new(HashMap::new()),
            trend_metric: TrendMetric::Tokens,
            heat_metric: HeatMetric::Token,
            session_sort: SessionSort::Updated,
            evo_mode: EvoMode::Total,
            breakdown_view: BreakdownView::Groups,
            step_filter: StepFilter::All,
            ctx_view_reveal: motion::SurfaceReveal::default(),
            step_list_reveal: motion::SurfaceReveal::default(),
            daily_trend_chart,
            activity_heatmap,
            evolution_chart,
            dna_strip,
            hovered_oa_model: None,
            hovered_quality: None,
            hovered_tok_cat: None,
            hovered_time_seg: None,
            hovered_cap_key: None,
            hovered_session_time: None,
            hovered_dna_idx: None,
            dna_strip_hover: None,
            dna_row_hover: None,
            expanded_models: BTreeSet::new(),
            expanded_groups,
            expanded_steps: BTreeSet::new(),
            search_input,
            search_query: String::new(),
            search_gen: 0,
            search_task: None,
            remote_search_hits: None,
            remote_search_ver: 0,
            overview_gen: 0,
            overview_version: 0,
            loaded_overview_range_key: None,
            overview: None,
            cached_session_order: (0, String::new(), 0, SessionSort::Updated, Vec::new()),
            overview_loading: false,
            overview_load_started_at: Instant::now(),
            overview_enter_at: None,
            overview_error: None,
            overview_task: None,
            direct_session_pin: false,
            selected_session_id: None,
            explicit_leaf_id: None,
            resolved_leaf_id: None,
            session_gen: 0,
            session_detail_version: 0,
            cached_step_filter: (0, StepFilter::All, 0, 0, 0, Vec::new()),
            in_flight_session_key: None,
            loaded_session_key: None,
            session_detail: None,
            session_loading: false,
            session_load_started_at: Instant::now(),
            session_enter_at: None,
            session_error: None,
            session_task: None,
            expand_all_models_list: false,
            expand_all_sessions_list: false,
            expand_all_tools_list: false,
            expand_all_nested_list: false,
            expand_all_runbooks_list: false,
            expand_all_skills_list: false,
            expand_all_steps_list: false,
            expand_all_dna_list: false,
            expand_all_session_tools_list: false,
            scroll_handle: ScrollHandle::new(),
            smooth_scroll: SmoothWheelController::new(),
            session_picker_scroll: ScrollHandle::new(),
            session_picker_smooth: SmoothWheelController::new(),
            branch_picker_scroll: ScrollHandle::new(),
            branch_picker_smooth: SmoothWheelController::new(),
            _subs: vec![sub_search, sub_from, sub_to],
        }
    }

    pub(super) fn focus_for(&self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.control_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn cal_day_focus_for(&self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.cal_day_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn overview_item_focus_for(&self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.overview_item_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn session_item_focus_for(&self, key: &str, cx: &mut Context<Self>) -> FocusHandle {
        self.session_item_focus
            .borrow_mut()
            .entry(key.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(super) fn clear_hover_states(&mut self, cx: &mut Context<Self>) {
        self.hovered_oa_model = None;
        self.hovered_quality = None;
        self.hovered_tok_cat = None;
        self.hovered_time_seg = None;
        self.hovered_cap_key = None;
        self.hovered_session_time = None;
        self.hovered_dna_idx = None;
        self.dna_strip_hover = None;
        self.dna_row_hover = None;
        self.daily_trend_chart
            .update(cx, |chart, cx| chart.clear_hover(cx));
        self.activity_heatmap
            .update(cx, |heat, cx| heat.clear_hover(cx));
        self.evolution_chart
            .update(cx, |evo, cx| evo.clear_hover(cx));
        self.dna_strip.update(cx, |dna, cx| dna.clear_hover(cx));
    }

    fn sync_preset_bounds_for_today(&mut self, today: NaiveDate) {
        self.resolved_preset_day = today;
        self.resolved_preset_bounds = self.preset.resolve_bounds_for(today);
    }

    fn switch_topic(&mut self, next: InsightsTopic, cx: &mut Context<Self>) {
        if self.topic == next {
            return;
        }
        let dir = if next.index() > self.topic.index() {
            1.0
        } else {
            -1.0
        };
        self.topic = next;
        self.tab_slide.start(dir, cx);
        self.scroll_handle.set_offset(gpui::point(px(0.0), px(0.0)));
        self.clear_hover_states(cx);
        self.date_menu_open = false;
        self.cal_day_focus.borrow_mut().clear();
        if next != InsightsTopic::Session {
            self.session_picker_open = false;
            self.branch_picker_open = false;
        } else if let Some(sid) = self.selected_session_id.clone() {
            let want = (sid.clone(), self.explicit_leaf_id.clone());
            if self.loaded_session_key.as_ref() != Some(&want)
                && self.in_flight_session_key.as_ref() != Some(&want)
            {
                self.refresh_session_detail(sid, self.explicit_leaf_id.clone(), cx);
            }
        }
        cx.notify();
    }

    fn current_range_key(&self) -> String {
        format!(
            "{:?}|{}|{}|{}|{}|{}|{}",
            self.preset,
            self.resolved_preset_bounds.0.as_deref().unwrap_or(""),
            self.resolved_preset_bounds.1.as_deref().unwrap_or(""),
            self.selected_date.as_deref().unwrap_or(""),
            self.custom_from.as_deref().unwrap_or(""),
            self.custom_to.as_deref().unwrap_or(""),
            self.until_now
        )
    }

    fn invalidate_session_cache(&mut self, clear_explicit_leaf: bool) {
        if clear_explicit_leaf {
            self.explicit_leaf_id = None;
        }
        self.resolved_leaf_id = None;
        self.session_gen = self.session_gen.wrapping_add(1);
        self.session_detail_version = self.session_detail_version.wrapping_add(1);
        self.session_task = None;
        self.session_loading = false;
        self.session_detail = None;
        self.loaded_session_key = None;
        self.in_flight_session_key = None;
        self.session_error = None;
        self.expanded_steps.clear();
        self.expand_all_steps_list = false;
        self.expand_all_dna_list = false;
        self.expand_all_session_tools_list = false;
        self.session_item_focus.borrow_mut().clear();
    }

    /// 供导航栈回退至洞察页时调用，主动丢弃旧叶与旧缓存并重新拉取最新状态（R5-P1-02）。
    pub fn refresh_on_return(&mut self, cx: &mut Context<Self>) {
        self.date_menu_open = false;
        self.cal_day_focus.borrow_mut().clear();
        self.session_picker_open = false;
        self.branch_picker_open = false;
        self.clear_hover_states(cx);
        self.invalidate_session_cache(true);
        if self.topic == InsightsTopic::Session
            && self.direct_session_pin
            && let Some(sid) = self.selected_session_id.clone()
        {
            self.refresh_session_detail(sid, None, cx);
        }
        self.refresh_overview(cx);
    }

    /// Esc 逐层退栈入口：先关闭分支下拉 / 会话下拉 / 日期浮层并归还焦点，再允许外层返回上一页。
    pub fn dismiss_topmost_surface(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.topic == InsightsTopic::Session && self.branch_picker_open {
            self.branch_picker_open = false;
            self.branch_picker_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if self.topic == InsightsTopic::Session && self.session_picker_open {
            self.session_picker_open = false;
            self.session_picker_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        if self.date_menu_open {
            self.date_menu_open = false;
            self.date_input_error = None;
            self.cal_day_focus.borrow_mut().clear();
            self.date_trigger_focus.focus(window, cx);
            cx.notify();
            return true;
        }
        false
    }

    fn schedule_fulltext_search(&mut self, cx: &mut Context<Self>) {
        self.search_gen = self.search_gen.wrapping_add(1);
        let req_gen = self.search_gen;
        let query = self.search_query.trim().to_owned();
        if query.is_empty() {
            self.search_task = None;
            self.remote_search_hits = None;
            self.remote_search_ver = self.remote_search_ver.wrapping_add(1);
            return;
        }
        let client = self.client.clone();
        let query_lower = query.to_lowercase();
        self.search_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            const PAGE_SIZE: usize = 50;
            const MAX_PAGES: usize = 200;
            const MAX_RESTARTS: usize = 3;
            let mut ids = BTreeSet::new();
            let mut title_offset = 0usize;
            let mut content_offset = 0usize;
            let mut snapshot_token: Option<String> = None;
            let mut restarts = 0usize;
            let mut succeeded = false;
            for _ in 0..MAX_PAGES {
                let res = client
                    .search_sessions(
                        query.clone(),
                        None,
                        title_offset,
                        PAGE_SIZE,
                        content_offset,
                        PAGE_SIZE,
                        snapshot_token.clone(),
                    )
                    .await;
                let Ok(resp) = res else {
                    break;
                };
                succeeded = true;
                if let Some(prev) = snapshot_token.as_deref()
                    && !resp.snapshot_token.is_empty()
                    && resp.snapshot_token != prev
                {
                    restarts += 1;
                    if restarts > MAX_RESTARTS {
                        break;
                    }
                    // 服务端快照已换代并返回了新快照首页，丢弃旧页集合与旧偏移重新累计
                    ids.clear();
                    title_offset = 0;
                    content_offset = 0;
                }
                if !resp.snapshot_token.is_empty() {
                    snapshot_token = Some(resp.snapshot_token);
                }
                let got_titles = resp.title_matches.len();
                let got_contents = resp.content_matches.len();
                for item in resp.title_matches {
                    ids.insert(item.session_id);
                }
                for item in resp.content_matches {
                    ids.insert(item.session_id);
                }
                title_offset = title_offset.saturating_add(got_titles);
                content_offset = content_offset.saturating_add(got_contents);
                let more_title = resp.title_has_more && got_titles > 0;
                let more_content = resp.content_has_more && got_contents > 0;
                if !more_title && !more_content {
                    break;
                }
            }
            if succeeded {
                let _ = weak.update(cx, |this, cx| {
                    if this.search_gen != req_gen {
                        return;
                    }
                    this.remote_search_hits = Some((query_lower, ids));
                    this.remote_search_ver = this.remote_search_ver.wrapping_add(1);
                    cx.notify();
                });
            }
        }));
    }

    pub fn open_overview(&mut self, cx: &mut Context<Self>) {
        self.topic = InsightsTopic::Overview;
        self.direct_session_pin = false;
        self.date_menu_open = false;
        self.cal_day_focus.borrow_mut().clear();
        self.session_picker_open = false;
        self.branch_picker_open = false;
        self.clear_hover_states(cx);
        self.invalidate_session_cache(true);
        self.refresh_overview(cx);
    }

    pub fn open_for_session(&mut self, session_id: Option<String>, cx: &mut Context<Self>) {
        self.date_menu_open = false;
        self.cal_day_focus.borrow_mut().clear();
        self.session_picker_open = false;
        self.branch_picker_open = false;
        self.clear_hover_states(cx);
        if let Some(sid) = session_id {
            self.topic = InsightsTopic::Session;
            self.direct_session_pin = true;
            self.selected_session_id = Some(sid.clone());
            self.step_filter = StepFilter::All;
            self.invalidate_session_cache(true);
            self.refresh_session_detail(sid, None, cx);
            self.refresh_overview(cx);
        } else {
            self.open_overview(cx);
        }
    }

    pub fn refresh_overview(&mut self, cx: &mut Context<Self>) {
        self.sync_preset_bounds_for_today(Local::now().date_naive());
        let range_key = self.current_range_key();
        let range_changed = self.loaded_overview_range_key.as_deref() != Some(range_key.as_str());
        // 刷新未完成前始终清空旧概览并保持加载态，避免先显旧数据再闪回入场动效。
        self.clear_hover_states(cx);
        self.overview = None;
        self.loaded_overview_range_key = None;
        self.overview_version = self.overview_version.wrapping_add(1);
        self.overview_item_focus.borrow_mut().clear();
        self.overview_enter_at = None;
        if range_changed {
            self.expand_all_models_list = false;
            self.expand_all_sessions_list = false;
            self.expand_all_tools_list = false;
            self.expand_all_nested_list = false;
            self.expand_all_runbooks_list = false;
            self.expand_all_skills_list = false;
            if !self.direct_session_pin {
                self.selected_session_id = None;
                self.invalidate_session_cache(true);
            }
        }
        let (from, to, date) = if let Some(d) = self.selected_date.clone() {
            (None, None, Some(d))
        } else if self.preset == DatePreset::Custom {
            let f = self.custom_from.clone();
            let t = if self.until_now {
                None
            } else {
                self.custom_to.clone().or_else(|| f.clone())
            };
            (f, t, None)
        } else {
            let (f, t) = self.resolved_preset_bounds.clone();
            (f, t, None)
        };
        self.overview_gen = self.overview_gen.wrapping_add(1);
        let req_gen = self.overview_gen;
        self.overview_loading = true;
        self.overview_load_started_at = cx.background_executor().now();
        self.overview_error = None;
        let client = self.client.clone();
        self.overview_task = Some(cx.spawn(async move |weak, cx| {
            // 留空 tz_offset_min，由本地服务端按事件发生时刻的本地历史时区（含夏令时）分桶
            let res = client.get_insights_overview(from, to, date, None).await;
            let _ = weak.update(cx, |this, cx| {
                if this.overview_gen != req_gen {
                    return;
                }
                this.overview_loading = false;
                match res {
                    Ok(dto) => {
                        if !this.direct_session_pin {
                            let still_present = this
                                .selected_session_id
                                .as_deref()
                                .is_some_and(|sid| dto.sessions.iter().any(|s| s.id == sid));
                            if !still_present {
                                let next_sid = dto.sessions.first().map(|s| s.id.clone());
                                if this.selected_session_id != next_sid {
                                    this.selected_session_id = next_sid;
                                    this.step_filter = StepFilter::All;
                                    this.invalidate_session_cache(true);
                                }
                            }
                        }
                        this.overview = Some(Arc::new(dto));
                        this.loaded_overview_range_key = Some(range_key);
                        this.overview_version = this.overview_version.wrapping_add(1);
                        this.overview_item_focus.borrow_mut().clear();
                        this.overview_enter_at = Some(cx.background_executor().now());
                        this.overview_error = None;
                        if this.topic == InsightsTopic::Session
                            && let Some(sid) = this.selected_session_id.clone()
                        {
                            let want = (sid.clone(), this.explicit_leaf_id.clone());
                            if this.loaded_session_key.as_ref() != Some(&want)
                                && this.in_flight_session_key.as_ref() != Some(&want)
                            {
                                this.refresh_session_detail(sid, this.explicit_leaf_id.clone(), cx);
                            }
                        }
                    }
                    Err(err) => {
                        this.overview = None;
                        this.loaded_overview_range_key = None;
                        this.overview_version = this.overview_version.wrapping_add(1);
                        this.overview_error = Some(SharedString::from(err.to_string()));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn refresh_session_detail(
        &mut self,
        session_id: String,
        leaf_id: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let req_key = (session_id.clone(), leaf_id.clone());
        if self.in_flight_session_key.as_ref() == Some(&req_key) && self.session_loading {
            return;
        }
        let scope_changed = self.session_detail.as_ref().is_some_and(|d| {
            d.session_id != session_id || (leaf_id.is_some() && d.leaf_id != leaf_id)
        });
        if scope_changed {
            self.session_detail = None;
            self.loaded_session_key = None;
            self.expanded_steps.clear();
            self.session_item_focus.borrow_mut().clear();
        }
        self.clear_hover_states(cx);
        self.session_gen = self.session_gen.wrapping_add(1);
        let req_gen = self.session_gen;
        self.in_flight_session_key = Some(req_key.clone());
        self.session_loading = true;
        self.session_load_started_at = cx.background_executor().now();
        self.session_enter_at = None;
        self.expand_all_steps_list = false;
        self.expand_all_dna_list = false;
        self.expand_all_session_tools_list = false;
        self.session_error = None;
        let client = self.client.clone();
        let expected_sid = session_id.clone();
        self.session_task = Some(cx.spawn(async move |weak, cx| {
            let res = client.get_insights_session(session_id, leaf_id, None).await;
            let _ = weak.update(cx, |this, cx| {
                if this.session_gen != req_gen
                    || this.selected_session_id.as_deref() != Some(expected_sid.as_str())
                {
                    return;
                }
                this.in_flight_session_key = None;
                this.session_loading = false;
                match res {
                    Ok(dto) => {
                        this.resolved_leaf_id = dto.leaf_id.clone();
                        this.loaded_session_key = Some(req_key);
                        this.session_detail = Some(Arc::new(dto));
                        this.session_detail_version = this.session_detail_version.wrapping_add(1);
                        this.session_item_focus.borrow_mut().clear();
                        this.session_enter_at = Some(cx.background_executor().now());
                        this.session_error = None;
                    }
                    Err(err) => {
                        this.session_detail = None;
                        this.loaded_session_key = None;
                        this.session_detail_version = this.session_detail_version.wrapping_add(1);
                        this.session_error = Some(SharedString::from(err.to_string()));
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(super) fn select_session_for_detail(&mut self, sid: String, cx: &mut Context<Self>) {
        if self.topic != InsightsTopic::Session {
            self.tab_slide.start(1.0, cx);
        }
        self.topic = InsightsTopic::Session;
        self.session_picker_open = false;
        self.branch_picker_open = false;
        self.direct_session_pin = false;
        self.selected_session_id = Some(sid.clone());
        self.step_filter = StepFilter::All;
        self.clear_hover_states(cx);
        self.invalidate_session_cache(true);
        self.refresh_session_detail(sid, None, cx);
    }

    fn sync_date_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (f, t) = if let Some(d) = self.selected_date.clone() {
            (Some(d.clone()), Some(d))
        } else if self.preset == DatePreset::Custom {
            (
                self.custom_from.clone(),
                if self.until_now {
                    None
                } else {
                    self.custom_to.clone()
                },
            )
        } else {
            self.resolved_preset_bounds.clone()
        };
        let from_val = f.unwrap_or_default();
        let to_val = t.unwrap_or_default();
        self.draft_until_now = if self.selected_date.is_some() {
            false
        } else if self.preset == DatePreset::Custom {
            self.until_now
        } else {
            self.preset != DatePreset::Yesterday
        };
        self.draft_from = from_val.clone();
        self.draft_to = if self.draft_until_now {
            String::new()
        } else {
            to_val.clone()
        };
        let anchor = parse_valid_ymd_date(if !to_val.is_empty() {
            &to_val
        } else {
            &from_val
        })
        .unwrap_or_else(|| Local::now().date_naive());
        self.cal_day_focus.borrow_mut().clear();
        self.cal_year = anchor.year().clamp(MIN_CALENDAR_YEAR, MAX_CALENDAR_YEAR);
        self.cal_month = anchor.month();
        let display_from = fmt_ymd_slash(&from_val);
        let display_to = if self.draft_until_now {
            String::new()
        } else {
            fmt_ymd_slash(&to_val)
        };
        self.date_from_input
            .update(cx, |st, cx| st.set_value(display_from, window, cx));
        self.date_to_input
            .update(cx, |st, cx| st.set_value(display_to, window, cx));
    }

    fn select_calendar_day(&mut self, ymd: String, window: &mut Window, cx: &mut Context<Self>) {
        let was_until_now = self.draft_until_now;
        self.draft_until_now = false;
        self.date_input_error = None;
        if self.draft_from.is_empty()
            || (!self.draft_from.is_empty() && (!self.draft_to.is_empty() || was_until_now))
        {
            self.draft_from = ymd;
            self.draft_to.clear();
        } else if ymd < self.draft_from {
            self.draft_to = self.draft_from.clone();
            self.draft_from = ymd;
        } else {
            self.draft_to = ymd;
        }
        let f_val = fmt_ymd_slash(&self.draft_from);
        let t_val = fmt_ymd_slash(&self.draft_to);
        self.date_from_input
            .update(cx, |st, cx| st.set_value(f_val, window, cx));
        self.date_to_input
            .update(cx, |st, cx| st.set_value(t_val, window, cx));
        cx.notify();
    }

    fn apply_custom_date_range(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_from = self.date_from_input.read(cx).value().trim().to_owned();
        let raw_to = if self.draft_until_now {
            String::new()
        } else {
            self.date_to_input.read(cx).value().trim().to_owned()
        };
        let mut from = if raw_from.is_empty() {
            None
        } else {
            match parse_valid_ymd(&raw_from) {
                Some(v) => Some(v),
                None => {
                    self.date_input_error = Some(SharedString::from("开始日期需为 YYYY/MM/DD"));
                    cx.notify();
                    return;
                }
            }
        };
        let mut to = if raw_to.is_empty() {
            None
        } else {
            match parse_valid_ymd(&raw_to) {
                Some(v) => Some(v),
                None => {
                    self.date_input_error = Some(SharedString::from("结束日期需为 YYYY/MM/DD"));
                    cx.notify();
                    return;
                }
            }
        };
        if !self.draft_until_now && to.is_none() && from.is_some() {
            to = from.clone();
        }
        if let (Some(f), Some(t)) = (&from, &to)
            && f > t
        {
            std::mem::swap(&mut from, &mut to);
        }
        self.date_input_error = None;
        self.selected_date = None;
        if from.is_none() && to.is_none() {
            self.preset = DatePreset::All;
            self.custom_from = None;
            self.custom_to = None;
            self.until_now = true;
        } else {
            self.preset = DatePreset::Custom;
            self.custom_from = from;
            self.until_now = self.draft_until_now;
            self.custom_to = if self.draft_until_now { None } else { to };
        }
        self.date_menu_open = false;
        self.cal_day_focus.borrow_mut().clear();
        self.date_trigger_focus.focus(window, cx);
        self.refresh_overview(cx);
    }

    fn ensure_cached_step_filter(&mut self) {
        let Some(detail) = self.session_detail.as_deref() else {
            if !self.cached_step_filter.5.is_empty() {
                self.cached_step_filter.5.clear();
            }
            return;
        };
        let matched = self.selected_session_id.as_deref() == Some(detail.session_id.as_str());
        if !matched {
            if !self.cached_step_filter.5.is_empty() {
                self.cached_step_filter.5.clear();
            }
            return;
        }
        if self.cached_step_filter.0 == self.session_detail_version
            && self.cached_step_filter.1 == self.step_filter
        {
            return;
        }
        let mut cnt_comp = 0usize;
        let mut cnt_anom = 0usize;
        let mut cnt_ev = 0usize;
        for st in &detail.steps {
            match st.category.as_str() {
                "compaction" => cnt_comp += 1,
                "anomaly" => cnt_anom += 1,
                "event" => cnt_ev += 1,
                _ => {}
            }
        }
        let effective_sf = if self.step_filter == StepFilter::Event && cnt_ev == 0 {
            StepFilter::All
        } else {
            self.step_filter
        };
        let indices: Vec<usize> = detail
            .steps
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                let keep = match effective_sf {
                    StepFilter::All => true,
                    StepFilter::Compaction => s.category == "compaction",
                    StepFilter::Anomaly => s.category == "anomaly",
                    StepFilter::Event => s.category == "event",
                };
                keep.then_some(idx)
            })
            .collect();
        self.cached_step_filter = (
            self.session_detail_version,
            self.step_filter,
            cnt_comp,
            cnt_anom,
            cnt_ev,
            indices,
        );
    }

    fn ensure_cached_session_order(&mut self) {
        let Some(ov) = self.overview.as_deref() else {
            if !self.cached_session_order.4.is_empty() {
                self.cached_session_order.4.clear();
            }
            return;
        };
        if self.cached_session_order.0 == self.overview_version
            && self.cached_session_order.1 == self.search_query
            && self.cached_session_order.2 == self.remote_search_ver
            && self.cached_session_order.3 == self.session_sort
        {
            return;
        }
        let q_lower = self.search_query.trim().to_lowercase();
        let remote_ids = self
            .remote_search_hits
            .as_ref()
            .filter(|(q, _)| q == &q_lower)
            .map(|(_, ids)| ids);
        let mut indices: Vec<usize> = ov
            .sessions
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                if q_lower.is_empty() {
                    return Some(idx);
                }
                if remote_ids.is_some_and(|ids| ids.contains(&s.id)) {
                    return Some(idx);
                }
                let matched = s.title.to_lowercase().contains(&q_lower)
                    || s.model.to_lowercase().contains(&q_lower)
                    || s.provider.to_lowercase().contains(&q_lower)
                    || s.search_preview.to_lowercase().contains(&q_lower);
                matched.then_some(idx)
            })
            .collect();
        let sort_mode = self.session_sort;
        indices.sort_by(|&ai, &bi| {
            let a = &ov.sessions[ai];
            let b = &ov.sessions[bi];
            match sort_mode {
                SessionSort::Updated => b.updated_at_ms.cmp(&a.updated_at_ms),
                SessionSort::Tokens => b.total_tokens.cmp(&a.total_tokens),
                SessionSort::Context => b.current_context_tokens.cmp(&a.current_context_tokens),
            }
        });
        self.cached_session_order = (
            self.overview_version,
            self.search_query.clone(),
            self.remote_search_ver,
            sort_mode,
            indices,
        );
    }

    fn range_trigger_parts(&self) -> (String, Option<String>) {
        if let Some(ref d) = self.selected_date {
            return ("单日".to_owned(), Some(d.replace('-', "/")));
        }
        match self.preset {
            DatePreset::All => ("全部时间".to_owned(), None),
            DatePreset::Today => {
                let (f, _) = &self.resolved_preset_bounds;
                ("今天".to_owned(), f.as_ref().map(|v| v.replace('-', "/")))
            }
            DatePreset::Yesterday => {
                let (f, _) = &self.resolved_preset_bounds;
                ("昨天".to_owned(), f.as_ref().map(|v| v.replace('-', "/")))
            }
            DatePreset::Day7 | DatePreset::Day14 | DatePreset::Day30 => {
                let (f, t) = &self.resolved_preset_bounds;
                let span = f.as_deref().zip(t.as_deref()).map(|(a, b)| fmt_span(a, b));
                (format!("近 {}", self.preset.label()), span)
            }
            DatePreset::Custom => match (&self.custom_from, &self.custom_to, self.until_now) {
                (Some(f), Some(t), false) => ("自定义".to_owned(), Some(fmt_span(f, t))),
                (Some(f), _, _) => (
                    "自定义".to_owned(),
                    Some(format!("{} 起", f.replace('-', "/"))),
                ),
                (None, Some(t), false) => (
                    "自定义".to_owned(),
                    Some(format!("截至 {}", t.replace('-', "/"))),
                ),
                _ => ("全部时间".to_owned(), None),
            },
        }
    }
}

impl Render for InsightsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 跨午夜检查：相对预设下本地自然日变化时延后刷新，确保标题、缓存键和数据始终一致
        let today = Local::now().date_naive();
        if self.selected_date.is_none()
            && !matches!(self.preset, DatePreset::All | DatePreset::Custom)
            && today != self.resolved_preset_day
            && !self.overview_loading
        {
            let weak = cx.weak_entity();
            window.defer(cx, move |_, cx| {
                let _ = weak.update(cx, |this, cx| {
                    if this.selected_date.is_none()
                        && !matches!(this.preset, DatePreset::All | DatePreset::Custom)
                        && Local::now().date_naive() != this.resolved_preset_day
                    {
                        this.refresh_overview(cx);
                    }
                });
            });
        }

        self.ensure_cached_session_order();
        self.ensure_cached_step_filter();
        let theme = DesktopThemeGlobal::current(cx);
        let palette = theme.palette;
        let mono_family = theme.mono_font_family;
        let colors = InsightColors::for_palette(&palette);
        let tabular = motion::tabular_nums_features();
        let entity = cx.entity();
        let scale_factor = window.scale_factor();

        let current_rk = self.current_range_key();
        let matched_overview = if self.overview_loading {
            None
        } else {
            self.overview
                .as_ref()
                .filter(|_| self.loaded_overview_range_key.as_deref() == Some(current_rk.as_str()))
                .cloned()
        };

        let session_count = matched_overview.as_ref().map(|o| o.range.session_count);

        let (date_pre, date_rng) = self.range_trigger_parts();
        let date_menu_open = self.date_menu_open;
        let date_p = motion::surface_presence(
            "ci-date-pop-pres",
            date_menu_open,
            motion::POPOVER_OPEN,
            window,
            cx,
        );
        let (date_btn_hov, date_btn_hs) = PointerFlag::keyed("ci-date-btn-hov", window, cx);
        let date_btn_bg = if date_menu_open {
            palette.bg_elevated
        } else {
            motion::lerp_hsla(
                palette.bg_surface,
                palette.bg_item_hover,
                motion::animated_state_progress("ci-date-btn-bg", date_btn_hov, window, cx),
            )
        };
        let e_toggle_date = entity.clone();

        let date_trigger_focused = self.date_trigger_focus.is_focused(window);
        let mut date_btn = apply_scale(div(), scale::UI)
            .id("insights-date-trigger")
            .track_focus(&self.date_trigger_focus)
            .test_support()
            .a11y_button("insights-date-trigger", "选择日期区间")
            .h(height::CONTROL)
            .px(px(10.0))
            .rounded(radius::CONTROL)
            .border_1()
            .border_color(if date_menu_open || date_trigger_focused {
                palette.border_focus
            } else {
                palette.border_subtle
            })
            .bg(date_btn_bg)
            .text_color(palette.text_primary)
            .font_features(tabular.clone())
            .flex()
            .items_center()
            .gap(px(7.0))
            .on_hover(move |h, w, cx| {
                if *h {
                    PointerFlag::enter(&date_btn_hs, w, cx);
                } else {
                    PointerFlag::set(&date_btn_hs, false, cx);
                }
            })
            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, w, cx| {
                e_toggle_date.update(cx, |this, cx| {
                    this.date_menu_open = !this.date_menu_open;
                    this.date_input_error = None;
                    if this.date_menu_open {
                        this.session_picker_open = false;
                        this.branch_picker_open = false;
                        this.sync_date_inputs(w, cx);
                    } else {
                        this.cal_day_focus.borrow_mut().clear();
                    }
                    cx.notify();
                });
            })
            .child(if self.overview_loading {
                motion::animated_accent_ring_spinner(
                    "ci-date-spin",
                    icon::XS,
                    palette.border_strong,
                    palette.text_secondary,
                    1.0,
                    0.0,
                    1.0,
                    true,
                    window,
                    cx,
                )
            } else {
                Icon::new(IconName::Calendar)
                    .size(icon::XS)
                    .text_color(if date_menu_open {
                        palette.text_primary
                    } else {
                        palette.text_secondary
                    })
                    .into_any_element()
            })
            .child(apply_scale(div(), scale::UI_MEDIUM).child(cjk_inline_label(date_pre)));
        if date_trigger_focused {
            date_btn = date_btn.shadow(palette.inline_edit_shadows(1.0));
        }
        if let Some(rng) = date_rng {
            date_btn = date_btn
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_muted)
                        .child("·"),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child(SharedString::from(rng)),
                );
        }
        date_btn = date_btn.child(motion::animated_chevron(
            "ci-date-chev",
            date_menu_open,
            true,
            icon::XS,
            if date_menu_open {
                palette.text_primary
            } else {
                palette.text_muted
            },
            window,
            cx,
        ));

        // 玻璃态日期区间浮层（对齐 10 > gML5y：320px 宽、分隔线、无间隙连续选区色带、16×16 复选框）
        let date_pop_opt = (date_menu_open || date_p > 0.001).then(|| {
            let mut preset_row = div().w_full().flex().items_center().gap(space::TIGHT);
            for preset in [
                DatePreset::Today,
                DatePreset::Yesterday,
                DatePreset::Day7,
                DatePreset::Day14,
                DatePreset::Day30,
                DatePreset::All,
            ] {
                let is_active = self.selected_date.is_none() && self.preset == preset;
                let pid = format!("insights-preset-{:?}", preset);
                let pf = self.focus_for(&pid, cx);
                let e = entity.clone();
                preset_row = preset_row.child(
                    apply_scale(
                        div(),
                        if is_active {
                            scale::UI_MEDIUM
                        } else {
                            scale::UI
                        },
                    )
                    .id(SharedString::from(pid))
                    .track_focus(&pf)
                    .test_support()
                    .flex_1()
                    .h(height::INLINE)
                    .whitespace_nowrap()
                    .rounded(radius::CONTROL)
                    .bg(if is_active {
                        palette.accent_subtle
                    } else {
                        palette.bg_surface
                    })
                    .text_color(if is_active {
                        palette.accent_ink
                    } else {
                        palette.text_secondary
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .hover(|st| {
                        if is_active {
                            st
                        } else {
                            st.bg(palette.bg_item_hover)
                                .text_color(palette.text_primary)
                        }
                    })
                    .on_click(move |_, w, cx| {
                        e.update(cx, |this, cx| {
                            this.preset = preset;
                            this.custom_from = None;
                            this.custom_to = None;
                            this.until_now = preset != DatePreset::Yesterday;
                            this.selected_date = None;
                            this.date_menu_open = false;
                            this.date_input_error = None;
                            this.cal_day_focus.borrow_mut().clear();
                            this.date_trigger_focus.focus(w, cx);
                            this.refresh_overview(cx);
                        });
                    })
                    .child(preset.label()),
                );
            }

            let e_prev_m = entity.clone();
            let e_next_m = entity.clone();
            let prev_m_focus = self.focus_for("insights-cal-prev", cx);
            let next_m_focus = self.focus_for("insights-cal-next", cx);
            let cal_head = div()
                .w_full()
                .h(height::INLINE)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .id("insights-cal-prev")
                        .track_focus(&prev_m_focus)
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|st| st.bg(palette.bg_item_hover))
                        .on_click(move |_, _, cx| {
                            e_prev_m.update(cx, |this, cx| {
                                let (y, m) =
                                    shift_calendar_month(this.cal_year, this.cal_month, -1);
                                if y != this.cal_year || m != this.cal_month {
                                    this.cal_day_focus.borrow_mut().clear();
                                    this.cal_year = y;
                                    this.cal_month = m;
                                    this.cal_slide.start(-1.0, cx);
                                    cx.notify();
                                }
                            });
                        })
                        .child(
                            Icon::new(IconName::ChevronLeft)
                                .size(icon::SM)
                                .text_color(palette.text_secondary),
                        ),
                )
                .child(
                    apply_scale(div(), scale::UI_MEDIUM)
                        .font_features(tabular.clone())
                        .text_color(palette.text_primary)
                        .child(SharedString::from(format!(
                            "{} 年 {} 月",
                            self.cal_year, self.cal_month
                        ))),
                )
                .child(
                    div()
                        .id("insights-cal-next")
                        .track_focus(&next_m_focus)
                        .w(px(24.0))
                        .h(px(24.0))
                        .rounded(radius::CONTROL)
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|st| st.bg(palette.bg_item_hover))
                        .on_click(move |_, _, cx| {
                            e_next_m.update(cx, |this, cx| {
                                let (y, m) = shift_calendar_month(this.cal_year, this.cal_month, 1);
                                if y != this.cal_year || m != this.cal_month {
                                    this.cal_day_focus.borrow_mut().clear();
                                    this.cal_year = y;
                                    this.cal_month = m;
                                    this.cal_slide.start(1.0, cx);
                                    cx.notify();
                                }
                            });
                        })
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(icon::SM)
                                .text_color(palette.text_secondary),
                        ),
                );

            let today_ymd = Local::now().date_naive().format("%Y-%m-%d").to_string();
            let eff_to = if self.draft_from.is_empty() {
                ""
            } else if self.draft_until_now {
                today_ymd.as_str()
            } else if !self.draft_to.is_empty() {
                self.draft_to.as_str()
            } else {
                self.draft_from.as_str()
            };
            let (cal_op, cal_dx) = self.cal_slide.sample(window, cx);
            let mut cal_grid = div()
                .id(if date_menu_open {
                    "insights-date-cal-grid"
                } else {
                    "insights-date-cal-grid-exit"
                })
                .test_support()
                .relative()
                .left(cal_dx)
                .opacity(cal_op)
                .flex()
                .flex_col()
                .gap(space::MICRO)
                .font_features(tabular.clone());
            let mut wd_row = div().w_full().flex().items_center();
            for wd in ["一", "二", "三", "四", "五", "六", "日"] {
                wd_row = wd_row.child(
                    apply_scale(div(), scale::UI)
                        .flex_1()
                        .h(px(20.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(palette.text_muted)
                        .child(wd),
                );
            }
            cal_grid = cal_grid.child(wd_row);
            let cal_cells = build_calendar_cells(self.cal_year, self.cal_month);
            for week in cal_cells.chunks(7) {
                let mut wrow = div().w_full().flex().items_center();
                for cell in week {
                    let Some((ymd, day_num, muted)) = cell else {
                        wrow = wrow.child(div().flex_1().h(px(26.0)));
                        continue;
                    };
                    let is_edge = (!self.draft_from.is_empty() && ymd == &self.draft_from)
                        || (!eff_to.is_empty() && ymd.as_str() == eff_to);
                    let in_range = !self.draft_from.is_empty()
                        && !eff_to.is_empty()
                        && ymd.as_str() >= self.draft_from.as_str()
                        && ymd.as_str() <= eff_to;
                    let ymd_click = ymd.clone();
                    let e_day = entity.clone();
                    let day_id = format!("insights-cal-day-{ymd}");
                    let day_focus = self.cal_day_focus_for(&day_id, cx);
                    wrow = wrow.child(
                        apply_scale(div(), if is_edge { scale::UI_MEDIUM } else { scale::UI })
                            .id(SharedString::from(day_id))
                            .track_focus(&day_focus)
                            .flex_1()
                            .h(px(26.0))
                            .rounded(if in_range && !is_edge {
                                px(0.0)
                            } else {
                                radius::CONTROL
                            })
                            .bg(if is_edge {
                                palette.accent_solid
                            } else if in_range {
                                palette.accent_subtle
                            } else {
                                gpui::transparent_black()
                            })
                            .text_color(if is_edge {
                                palette.text_on_accent
                            } else if *muted {
                                palette.text_muted
                            } else if in_range {
                                palette.accent_ink
                            } else {
                                palette.text_primary
                            })
                            .opacity(if *muted && !is_edge && !in_range {
                                0.45
                            } else {
                                1.0
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|st| {
                                if is_edge {
                                    st
                                } else {
                                    st.bg(palette.bg_item_hover)
                                }
                            })
                            .on_click(move |_, w, cx| {
                                e_day.update(cx, |this, cx| {
                                    this.select_calendar_day(ymd_click.clone(), w, cx);
                                });
                            })
                            .child(SharedString::from(day_num.to_string())),
                    );
                }
                cal_grid = cal_grid.child(wrow);
            }

            let end_date_box = if self.draft_until_now {
                div()
                    .id("insights-date-to-disabled")
                    .test_support()
                    .flex_1()
                    .h(height::COMPACT)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .bg(palette.bg_surface)
                    .flex()
                    .items_center()
                    .child(
                        apply_scale(div(), scale::UI)
                            .font_features(tabular.clone())
                            .text_color(palette.text_muted)
                            .child(SharedString::from(fmt_ymd_slash(&today_ymd))),
                    )
            } else {
                div()
                    .id("insights-date-to-box")
                    .test_support()
                    .flex_1()
                    .h(height::COMPACT)
                    .px(space::INLINE)
                    .rounded(radius::CONTROL)
                    .border_1()
                    .border_color(palette.border_subtle)
                    .bg(palette.bg_surface)
                    .flex()
                    .items_center()
                    .child(
                        apply_scale(div(), scale::UI)
                            .font_features(tabular.clone())
                            .w_full()
                            .child(
                                Input::new(&self.date_to_input)
                                    .appearance(false)
                                    .bordered(false)
                                    .focus_bordered(false)
                                    .p_0(),
                            ),
                    )
            };

            let inputs_row = div()
                .w_full()
                .flex()
                .items_center()
                .gap(space::DETAIL)
                .child(
                    div()
                        .flex_1()
                        .h(height::COMPACT)
                        .px(space::INLINE)
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(palette.border_subtle)
                        .bg(palette.bg_surface)
                        .flex()
                        .items_center()
                        .child(
                            apply_scale(div(), scale::UI)
                                .font_features(tabular.clone())
                                .w_full()
                                .child(
                                    Input::new(&self.date_from_input)
                                        .appearance(false)
                                        .bordered(false)
                                        .focus_bordered(false)
                                        .p_0(),
                                ),
                        ),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_muted)
                        .child("–"),
                )
                .child(end_date_box);

            let e_until = entity.clone();
            let e_until_key = entity.clone();
            let e_reset = entity.clone();
            let e_apply = entity.clone();
            let until_focus = self.focus_for("insights-date-until-now", cx);
            let reset_focus = self.focus_for("insights-date-reset", cx);
            let apply_focus = self.focus_for("insights-date-apply", cx);
            let until_chk_mark = motion::animated_checkbox_mark(
                "insights-date-until-now-chk",
                self.draft_until_now,
                px(12.0),
                palette.text_on_accent,
                window,
                cx,
            );
            let (until_chk_bg, until_chk_border) = motion::animated_checkbox_colors(
                "insights-date-until-now-box",
                self.draft_until_now,
                false,
                &palette,
                window,
                cx,
            );
            let until_checkbox = div()
                .id("insights-date-until-now")
                .test_support()
                .track_focus(&until_focus)
                .a11y_checkbox("insights-date-until-now", "截至当前", self.draft_until_now)
                .h(height::INLINE)
                .rounded(radius::CONTROL)
                .flex()
                .items_center()
                .gap(space::DETAIL)
                .on_key_down(move |ev: &gpui::KeyDownEvent, w, cx| {
                    if matches!(ev.keystroke.key.as_str(), "enter" | "space")
                        && !ev.is_held
                        && ev.keystroke.modifiers == gpui::Modifiers::default()
                    {
                        e_until_key.update(cx, |this, cx| {
                            this.draft_until_now = !this.draft_until_now;
                            if this.draft_until_now {
                                this.draft_to.clear();
                                this.date_to_input
                                    .update(cx, |st, cx| st.set_value("", w, cx));
                            }
                            cx.notify();
                        });
                        cx.stop_propagation();
                    }
                })
                .on_click(move |_, w, cx| {
                    e_until.update(cx, |this, cx| {
                        this.draft_until_now = !this.draft_until_now;
                        if this.draft_until_now {
                            this.draft_to.clear();
                            this.date_to_input
                                .update(cx, |st, cx| st.set_value("", w, cx));
                        }
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded(radius::CONTROL)
                        .border_1()
                        .border_color(until_chk_border)
                        .bg(until_chk_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .children(until_chk_mark),
                )
                .child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.text_secondary)
                        .child(cjk_inline_label("截至当前")),
                );

            let foot_row = div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(until_checkbox)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(space::DETAIL)
                        .child(
                            apply_scale(div(), scale::UI)
                                .id("insights-date-reset")
                                .track_focus(&reset_focus)
                                .test_support()
                                .a11y_button("insights-date-reset", "重置")
                                .h(height::INLINE)
                                .px(space::INLINE)
                                .rounded(radius::CONTROL)
                                .text_color(palette.text_secondary)
                                .flex()
                                .items_center()
                                .hover(|st| {
                                    st.bg(palette.bg_item_hover)
                                        .text_color(palette.text_primary)
                                })
                                .on_click(move |_, w, cx| {
                                    e_reset.update(cx, |this, cx| {
                                        this.preset = DatePreset::Day30;
                                        this.custom_from = None;
                                        this.custom_to = None;
                                        this.until_now = true;
                                        this.draft_until_now = true;
                                        this.draft_from.clear();
                                        this.draft_to.clear();
                                        this.selected_date = None;
                                        this.date_input_error = None;
                                        this.date_menu_open = false;
                                        this.cal_day_focus.borrow_mut().clear();
                                        this.date_trigger_focus.focus(w, cx);
                                        this.refresh_overview(cx);
                                    });
                                })
                                .child("重置"),
                        )
                        .child(
                            apply_scale(div(), scale::UI_MEDIUM)
                                .id("insights-date-apply")
                                .track_focus(&apply_focus)
                                .test_support()
                                .a11y_button("insights-date-apply", "应用")
                                .h(height::INLINE)
                                .px(px(10.0))
                                .rounded(radius::CONTROL)
                                .bg(palette.accent_solid)
                                .text_color(palette.text_on_accent)
                                .flex()
                                .items_center()
                                .hover(|st| st.bg(palette.accent_hover))
                                .on_click(move |_, w, cx| {
                                    e_apply.update(cx, |this, cx| {
                                        this.apply_custom_date_range(w, cx);
                                    });
                                })
                                .child("应用"),
                        ),
                );

            let mut pop = div()
                .id(if date_menu_open {
                    "insights-date-popover"
                } else {
                    "insights-date-popover-exit"
                })
                .test_support()
                .occlude()
                .a11y_dialog("insights-date-popover", "选择日期区间")
                .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .w(px(320.0))
                .p(space::COMPONENT)
                .rounded(radius::ROW)
                .bg(palette.bg_glass)
                .border_1()
                .border_color(palette.border_hairline)
                .flex()
                .flex_col()
                .gap(px(10.0))
                .child(preset_row)
                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle))
                .child(cal_head)
                .child(cal_grid)
                .child(div().w_full().h(px(1.0)).bg(palette.border_subtle))
                .child(inputs_row)
                .child(foot_row);
            if let Some(err) = &self.date_input_error {
                pop = pop.child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.status_danger)
                        .child(err.clone()),
                );
            }

            gpui::deferred(div().absolute().right_0().top_full().pt(px(6.0)).child(
                motion::apply_popover_motion(
                    pop,
                    date_p,
                    -4.0,
                    scale_factor,
                    palette.craft_stack_shadows(),
                ),
            ))
            .with_priority(20)
        });

        // 统一 44px 顶栏标题行（「上下文洞察」+ 全程常驻中性「· N 个会话」）
        let head_left = div()
            .flex()
            .items_center()
            .gap(space::INLINE)
            .child(
                apply_scale(div(), scale::BODY_SEMIBOLD)
                    .text_color(palette.text_primary)
                    .child("上下文洞察"),
            )
            .children(session_count.map(|n| {
                div()
                    .flex()
                    .items_center()
                    .gap(space::INLINE)
                    .font_features(tabular.clone())
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_muted)
                            .child("·"),
                    )
                    .child(
                        apply_scale(div(), scale::UI)
                            .text_color(palette.text_muted)
                            .child(SharedString::from(format!("{n} 个会话"))),
                    )
            }));

        // 三专题 Tab 栏（240ms ease_in_out 滑动底线指示器）
        let bar_left_ref = self.tab_bar_left.clone();
        let tab_rects_ref = self.tab_rects.clone();
        let tab_measured = self.tab_measured.get();
        let active_rect = self.tab_rects.borrow()[self.topic.index()];

        let mut tabs = div()
            .relative()
            .w_full()
            .h(height::FIELD)
            .flex()
            .items_stretch()
            .gap(px(28.0))
            .on_prepaint(move |bounds, _, _| {
                bar_left_ref.set(f32::from(bounds.origin.x));
            });

        for (tab_idx, (topic, id, label)) in [
            (InsightsTopic::Overview, "insights-tab-overview", "概览"),
            (
                InsightsTopic::Composition,
                "insights-tab-composition",
                "构成与工具",
            ),
            (InsightsTopic::Session, "insights-tab-session", "会话明细"),
        ]
        .into_iter()
        .enumerate()
        {
            let active = self.topic == topic;
            let e = entity.clone();
            let (hov, hs) =
                PointerFlag::keyed(SharedString::from(format!("ci-tab-hov-{id}")), window, cx);
            let fg = if active {
                palette.text_primary
            } else {
                motion::lerp_hsla(
                    palette.text_secondary,
                    palette.text_primary,
                    motion::animated_state_progress(format!("ci-tab-fg-{id}"), hov, window, cx),
                )
            };
            let bl = self.tab_bar_left.clone();
            let tr = tab_rects_ref.clone();
            let tm = self.tab_measured.clone();

            tabs = tabs.child(
                apply_scale(div(), if active { scale::UI_MEDIUM } else { scale::UI })
                    .id(id)
                    .track_focus(&self.tab_focus[tab_idx])
                    .test_support()
                    .a11y_button(id, label)
                    .relative()
                    .h_full()
                    .text_color(fg)
                    .flex()
                    .items_center()
                    .on_prepaint(move |bounds, _, _| {
                        let x = (f32::from(bounds.origin.x) - bl.get()).max(0.0);
                        let w = f32::from(bounds.size.width).max(1.0);
                        tr.borrow_mut()[tab_idx] = (x, w);
                        if tab_idx == 2 {
                            tm.set(true);
                        }
                    })
                    .on_hover(move |h, w, cx| {
                        if *h {
                            PointerFlag::enter(&hs, w, cx);
                        } else {
                            PointerFlag::set(&hs, false, cx);
                        }
                    })
                    .on_click(move |_, _, cx| {
                        e.update(cx, |this, cx| this.switch_topic(topic, cx));
                    })
                    .child(label)
                    .children((active && !tab_measured).then(|| {
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .h(px(2.0))
                            .bg(palette.accent_solid)
                    })),
            );
        }

        if tab_measured && active_rect.1 > 0.5 {
            let ind_x = motion::snap_device_px(
                transition(
                    "ci-tab-ind-x",
                    active_rect.0,
                    Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                    window,
                    cx,
                ),
                scale_factor,
            );
            let ind_w = motion::snap_device_px(
                transition(
                    "ci-tab-ind-w",
                    active_rect.1,
                    Transition::new(motion::NORMAL).ease(motion::ease_in_out()),
                    window,
                    cx,
                ),
                scale_factor,
            );
            tabs = tabs.child(
                div()
                    .absolute()
                    .left(px(ind_x))
                    .bottom_0()
                    .w(px(ind_w))
                    .h(px(2.0))
                    .bg(palette.accent_solid),
            );
        }

        // 全站统一 44px 顶栏（816px 主脊线居中）
        let topbar_band = div()
            .w_full()
            .h(height::HEADER)
            .flex_shrink_0()
            .px(layout::SUBPAGE_HORIZONTAL_INSET)
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
                    .flex()
                    .items_center()
                    .child(head_left),
            );

        // 正文首行：40px 蓝色下划线页签（左）+ 日期选择触发器（右），收口至 816px 主脊线
        let controls_row = div()
            .w_full()
            .border_b_1()
            .border_color(palette.border_subtle)
            .flex()
            .items_center()
            .justify_between()
            .gap(space::SECTION)
            .child(div().flex_1().min_w_0().child(tabs))
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .child(date_btn)
                    .children(date_pop_opt),
            );

        let (slide_op, slide_dx) = self.tab_slide.sample(window, cx);
        let mut tab_content = div()
            .relative()
            .left(slide_dx)
            .opacity(slide_op)
            .w_full()
            .pt(space::GROUP)
            .flex()
            .flex_col();

        if self.topic == InsightsTopic::Session {
            if !self.direct_session_pin
                && let Some(err) = &self.overview_error
            {
                tab_content = tab_content.child(
                    apply_scale(div(), scale::UI)
                        .text_color(palette.status_danger)
                        .child(err.clone()),
                );
            } else if !self.direct_session_pin
                && (self.overview_loading || matched_overview.is_none())
            {
                tab_content = tab_content.child(render_insights_skeleton(
                    InsightsTopic::Session,
                    self.overview_load_started_at,
                    &palette,
                    window,
                    cx,
                ));
            } else {
                let sessions_slice = matched_overview
                    .as_deref()
                    .map_or(&[][..], |ov| ov.sessions.as_slice());
                tab_content = tab_content.child(self.render_session_tab(
                    sessions_slice,
                    &palette,
                    &colors,
                    &mono_family,
                    &tabular,
                    &entity,
                    window,
                    cx,
                ));
            }
        } else if let Some(err) = &self.overview_error {
            tab_content = tab_content.child(
                apply_scale(div(), scale::UI)
                    .text_color(palette.status_danger)
                    .child(err.clone()),
            );
        } else if self.overview_loading || matched_overview.is_none() {
            tab_content = tab_content.child(render_insights_skeleton(
                self.topic,
                self.overview_load_started_at,
                &palette,
                window,
                cx,
            ));
        } else if let Some(overview) = matched_overview {
            match self.topic {
                InsightsTopic::Overview => {
                    tab_content = tab_content.child(self.render_overview_tab(
                        &overview,
                        &palette,
                        &colors,
                        &mono_family,
                        &tabular,
                        &entity,
                        window,
                        cx,
                    ));
                }
                InsightsTopic::Composition => {
                    tab_content = tab_content.child(self.render_composition_tab(
                        overview.as_ref(),
                        &palette,
                        &colors,
                        &mono_family,
                        &tabular,
                        &entity,
                        window,
                        cx,
                    ));
                }
                InsightsTopic::Session => {}
            }
        }

        let page_body = div()
            .w_full()
            .max_w(layout::CENTER_COLUMN_MAX_WIDTH)
            .mx_auto()
            .pt(space::GROUP)
            .pb(px(32.0))
            .flex()
            .flex_col()
            .child(controls_row)
            .child(tab_content);

        let e_bg_dismiss = entity.clone();
        div()
            .id("insights-view")
            .test_support()
            .a11y_region("insights-view", "上下文洞察")
            .size_full()
            .bg(palette.bg_workspace)
            .overflow_hidden()
            .flex()
            .flex_col()
            .on_mouse_down(gpui::MouseButton::Left, move |_, _, cx| {
                e_bg_dismiss.update(cx, |this, cx| {
                    if this.date_menu_open || this.session_picker_open || this.branch_picker_open {
                        this.date_menu_open = false;
                        this.cal_day_focus.borrow_mut().clear();
                        this.session_picker_open = false;
                        this.branch_picker_open = false;
                        this.date_input_error = None;
                        cx.notify();
                    }
                });
            })
            .child(topbar_band)
            .child(
                smooth_wheel_scroll(
                    &self.scroll_handle,
                    &self.smooth_scroll,
                    cx.reduce_motion(),
                    div()
                        .id("insights-page-scroll")
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .px(layout::SUBPAGE_HORIZONTAL_INSET)
                        .overflow_y_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.scroll_handle)
                        .flex()
                        .flex_col()
                        .items_center()
                        .child(page_body.flex_shrink_0()),
                )
                .intercept_capture_lines(true),
            )
    }
}

#[cfg(test)]
mod scroll_tests {
    use gpui::{
        AppContext as _, Context, InteractiveElement as _, IntoElement, ParentElement as _, Render,
        ScrollDelta, ScrollEvent, ScrollHandle, ScrollSource, StatefulInteractiveElement as _,
        Styled as _, TouchPhase, Window, div, point, px,
    };
    use gpui_kit::base::ScrollbarHandle as _;
    use gpui_kit::test::TestWindowExt as _;

    use crate::theme::smooth_scroll::{SmoothWheelController, smooth_wheel_scroll};

    struct InsightsScrollFixture {
        handle: ScrollHandle,
        smooth: SmoothWheelController,
    }

    impl Render for InsightsScrollFixture {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut page_body = div()
                .w_full()
                .max_w(crate::theme::layout::CENTER_COLUMN_MAX_WIDTH)
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap(px(24.0))
                .child(
                    div()
                        .id("nested-h-scroll")
                        .w_full()
                        .overflow_x_scroll()
                        .child(div().min_w(px(1200.0)).h(px(240.0))),
                );
            for _ in 0..40 {
                page_body = page_body.child(div().w_full().h(px(48.0)).flex_shrink_0());
            }
            div()
                .size_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(div().w_full().h(px(96.0)).flex_shrink_0())
                .child(
                    smooth_wheel_scroll(
                        &self.handle,
                        &self.smooth,
                        false,
                        div()
                            .id("insights-page-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.handle)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(page_body),
                    )
                    .intercept_capture_lines(true),
                )
        }
    }

    #[gpui_kit::test]
    async fn insights_page_scroll_bounds_viewport_and_accelerates_over_overflow_x_children(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(gpui_kit::init);
        let handle = ScrollHandle::new();
        let smooth = SmoothWheelController::new();
        let h_view = handle.clone();
        let s_view = smooth.clone();
        let window = cx.add_window(move |_, _| InsightsScrollFixture {
            handle: h_view,
            smooth: s_view,
        });
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let max_scroll = f32::from(handle.content_size().height)
            - f32::from(handle.viewport_bounds().size.height);
        assert!(
            max_scroll > 500.0,
            "insights-page-scroll viewport must be flex-bounded below topbar; got max_scroll={max_scroll}"
        );

        // Dispatch vertical wheel directly over the nested overflow_x_scroll region (y = 180px).
        let ev = ScrollEvent {
            position: point(px(300.0), px(180.0)),
            delta: ScrollDelta::Lines(point(0.0, -3.0)),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        };
        vcx.simulate_event(ev);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        assert!(
            f32::from(handle.offset().y) < -1.0,
            "vertical wheel over overflow_x_scroll child must scroll insights-page-scroll; offset={:?}",
            handle.offset()
        );
        assert!(
            smooth.is_active(),
            "smooth wheel spring must engage for insights-page-scroll"
        );
    }

    #[gpui_kit::test]
    async fn m2_p0_01_segmented_strip_renders_with_tooltip_and_hover_without_debug_panic(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::rc::Rc;

        use crate::insights::widgets::{SegStripPart, segmented_strip};
        use crate::theme::DesktopThemeGlobal;

        cx.update(gpui_kit::init);
        struct StripFixture;
        impl Render for StripFixture {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = DesktopThemeGlobal::current(cx).palette;
                let parts = [
                    SegStripPart {
                        key: Some("a".to_owned()),
                        weight: 60.0,
                        color: palette.accent_solid,
                        tooltip: Some("段 A · 60k".to_owned()),
                    },
                    SegStripPart {
                        key: Some("b".to_owned()),
                        weight: 40.0,
                        color: palette.status_success,
                        tooltip: Some("段 B · 40k".to_owned()),
                    },
                ];
                let cb = Rc::new(|_: Option<String>, _: &mut gpui::App| {});
                div().w(px(400.0)).child(segmented_strip(
                    "test-strip",
                    px(8.0),
                    &parts,
                    None,
                    Some(cb),
                    &palette,
                    window,
                    cx,
                ))
            }
        }
        let window = cx.add_window(|_, _| StripFixture);
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();
    }

    #[test]
    fn m2_p0_02_calendar_bounds_and_month_clamp_never_overflow() {
        use crate::insights::format::{
            build_calendar_cells, fmt_ymd_slash, parse_valid_ymd, parse_valid_ymd_date,
            shift_calendar_month,
        };

        assert!(parse_valid_ymd_date("+262142-12-01").is_none());
        assert!(parse_valid_ymd_date("-0001-01-01").is_none());
        assert!(parse_valid_ymd_date("9999-12-31").is_none());
        assert!(parse_valid_ymd_date("1969-12-31").is_none());
        assert!(parse_valid_ymd_date("2026/02-28").is_none());
        assert!(parse_valid_ymd_date("2026-02-28").is_some());
        assert!(parse_valid_ymd_date("2026/02/28").is_some());
        assert_eq!(parse_valid_ymd("2026/02/28").as_deref(), Some("2026-02-28"));
        assert_eq!(fmt_ymd_slash("2026-11-22"), "2026/11/22");

        assert_eq!(shift_calendar_month(2100, 12, 1), (2100, 12));
        assert_eq!(shift_calendar_month(1970, 1, -1), (1970, 1));
        assert_eq!(shift_calendar_month(2026, 12, 1), (2027, 1));
        assert_eq!(shift_calendar_month(2026, 1, -1), (2025, 12));

        assert!(build_calendar_cells(262_142, 12).is_empty());
        let dec_2100 = build_calendar_cells(2100, 12);
        assert_eq!(dec_2100.len(), 42);
        assert!(dec_2100.iter().any(Option::is_none));
    }

    #[gpui_kit::test]
    async fn m2_p1_01_enter_and_space_activate_seg_opt_btn_once(cx: &mut gpui_kit::TestAppContext) {
        use std::cell::Cell;
        use std::rc::Rc;

        use gpui::{FocusHandle, KeyDownEvent, KeyUpEvent, Keystroke};

        use crate::insights::widgets::seg_opt_btn;
        use crate::theme::DesktopThemeGlobal;

        cx.update(gpui_kit::init);
        let hits = Rc::new(Cell::new(0usize));
        struct BtnFixture {
            focus: FocusHandle,
            hits: Rc<Cell<usize>>,
        }
        impl Render for BtnFixture {
            fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                let palette = DesktopThemeGlobal::current(cx).palette;
                let h = self.hits.clone();
                div().w(px(200.0)).h(px(60.0)).child(seg_opt_btn(
                    "test-seg-btn",
                    "切换",
                    false,
                    false,
                    &palette,
                    &self.focus,
                    move |_, _| {
                        h.set(h.get() + 1);
                    },
                    window,
                    cx,
                ))
            }
        }
        let h_clone = hits.clone();
        let window = cx.add_window(move |window, cx| {
            let focus = cx.focus_handle().tab_stop(true);
            focus.focus(window, cx);
            BtnFixture {
                focus,
                hits: h_clone,
            }
        });
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        for key in ["enter", "space"] {
            let ks = Keystroke::parse(key).unwrap();
            vcx.simulate_event(KeyDownEvent {
                keystroke: ks.clone(),
                is_held: false,
                prefer_character_input: false,
            });
            vcx.simulate_event(KeyUpEvent { keystroke: ks });
            vcx.update_window(win_handle, |_, window, cx| {
                window.render_frame(cx);
            })
            .unwrap();
        }
        assert_eq!(
            hits.get(),
            2,
            "Enter + Space full press/release sequences must each fire exactly once, not twice"
        );
    }

    #[gpui_kit::test]
    async fn m2_p1_02_and_03_long_charts_scroll_horizontally_and_axis_restriction_blocks_cross_bleed(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use std::sync::Arc;

        use cst_client::{
            ContextInsightsOverviewDto, ContextInsightsSessionDto, InsightsDailyTrendBucketDto,
            InsightsEvolutionStepDto,
        };

        use crate::insights::charts::{DailyTrendChartView, EvolutionChartView};
        use crate::insights::format::{EvoMode, TrendMetric};

        cx.update(gpui_kit::init);

        let mut ov = ContextInsightsOverviewDto::default();
        for i in 0..100usize {
            ov.daily_trend.push(InsightsDailyTrendBucketDto {
                date: format!("2026-01-{:02}", (i % 28) + 1),
                tokens: 1_000 + i as u64 * 100,
                sessions: 1,
                cache_hit_rate: Some(0.5),
                cstoa_points: 0,
            });
        }
        let ov_arc = Arc::new(ov);
        let chart = cx.new(|cx| {
            let mut v = DailyTrendChartView::new();
            v.sync(Arc::clone(&ov_arc), 1, TrendMetric::Tokens, cx);
            v
        });

        let mut sess = ContextInsightsSessionDto::default();
        for i in 0..500usize {
            sess.evolution.push(InsightsEvolutionStepDto {
                step_index: i + 1,
                entry_id: format!("e-{i}"),
                kind: "assistant".to_owned(),
                turn_number: i + 1,
                tokens_after: 1_000 + (i as u64) * 50,
                delta_tokens: 50,
                is_compaction: false,
                compaction_before: None,
                compaction_after: None,
                compaction_duration_ms: None,
                timestamp: "2026-01-01T00:00:00Z".to_owned(),
            });
        }
        let sess_arc = Arc::new(sess);
        let evo = cx.new(|cx| {
            let mut v = EvolutionChartView::new();
            v.sync(Arc::clone(&sess_arc), 1, EvoMode::Total, cx);
            v
        });

        let h_scroll = chart.read_with(cx, |v, _| v.scroll_handle());
        let evo_h_scroll = evo.read_with(cx, |v, _| v.scroll_handle());
        let v_scroll = ScrollHandle::new();
        let v_view = v_scroll.clone();
        let chart_view = chart.clone();
        let evo_view = evo.clone();

        struct ChartScrollHost {
            v_scroll: ScrollHandle,
            chart: gpui::Entity<DailyTrendChartView>,
            evo: gpui::Entity<EvolutionChartView>,
        }
        impl Render for ChartScrollHost {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                let mut body = div()
                    .w(px(600.0))
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .gap(px(24.0))
                    .child(self.chart.clone())
                    .child(self.evo.clone());
                for _ in 0..30 {
                    body = body.child(div().w_full().h(px(48.0)).flex_shrink_0());
                }
                div().w(px(600.0)).h(px(600.0)).overflow_hidden().child(
                    div()
                        .id("host-v-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .restrict_scroll_to_axis()
                        .track_scroll(&self.v_scroll)
                        .child(body),
                )
            }
        }

        let window = cx.add_window(move |_, _| ChartScrollHost {
            v_scroll: v_view,
            chart: chart_view,
            evo: evo_view,
        });
        let win_handle: gpui::AnyWindowHandle = window.into();
        let mut vcx = gpui::VisualTestContext::from_window(win_handle, cx);
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        let max_scroll_x = f32::from(h_scroll.content_size().width)
            - f32::from(h_scroll.viewport_bounds().size.width);
        assert!(
            max_scroll_x > 400.0,
            "100-day DailyTrendChartView in 600px host must have positive horizontal scroll range; got {max_scroll_x}"
        );
        let evo_max_scroll_x = f32::from(evo_h_scroll.content_size().width)
            - f32::from(evo_h_scroll.viewport_bounds().size.width);
        assert!(
            evo_max_scroll_x > 4000.0,
            "500-step EvolutionChartView in 600px host must have full horizontal scroll range; got {evo_max_scroll_x}"
        );

        // Vertical Pixels scroll over horizontal chart must scroll ONLY outer vertical container, not inner horizontal chart.
        vcx.simulate_event(ScrollEvent {
            position: point(px(260.0), px(80.0)),
            delta: ScrollDelta::Pixels(point(px(0.0), px(-60.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        assert!(
            f32::from(v_scroll.offset().y) < -10.0,
            "vertical pixel scroll must move outer vertical container"
        );
        assert!(
            f32::from(h_scroll.offset().x).abs() < 0.5,
            "vertical pixel scroll must NOT cross-scroll horizontal chart; offset_x={:?}",
            h_scroll.offset().x
        );

        // Pure horizontal Pixels scroll over horizontal chart must move ONLY inner horizontal chart, not outer vertical container.
        let prev_vy = f32::from(v_scroll.offset().y);
        vcx.simulate_event(ScrollEvent {
            position: point(px(260.0), px(80.0)),
            delta: ScrollDelta::Pixels(point(px(-80.0), px(0.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: TouchPhase::Moved,
            source: ScrollSource::Pointer,
        });
        vcx.update_window(win_handle, |_, window, cx| {
            window.render_frame(cx);
        })
        .unwrap();

        assert!(
            f32::from(h_scroll.offset().x) < -10.0,
            "horizontal pixel scroll must move inner chart"
        );
        assert!(
            (f32::from(v_scroll.offset().y) - prev_vy).abs() < 0.5,
            "horizontal pixel scroll must NOT move outer vertical container"
        );
    }
}
