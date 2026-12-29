#![warn(unreachable_pub)]

//! Pure Rust in-window terminal engine for `cst-pilot.exe` (Phase 10).
//!
//! Renders `cst-client` state into an in-memory Ratatui `Buffer` with zero GPUI or OS console
//! dependencies so `cst-desktop/src/tui/` can rasterize cells directly on the GPU in the same
//! frame as window resizes, DPI changes, and sidebar transitions.

pub mod backend;
pub mod branding;
pub mod code_syntax;
pub mod commands;
pub mod conversation;
pub mod editor;
pub mod engine;
mod layout_cache;
pub mod markdown;
pub mod selection;
pub mod status_bar;
pub mod theme;
pub mod tree;

pub use backend::MemoryBackend;
pub use branding::{
    BRANDING_FREEZE_AT_SECS, BrandingArtRow, BrandingArtSpan, BrandingHeaderInput,
    branding_art_span, render_branding_header,
};
pub use code_syntax::{CodeLanguage, CodeTokenKind, tokenize_code_block, tokenize_code_lines};
pub use commands::{
    ALL_THINKING_LEVELS, ContextBarSegment, ContextReadout, ContextSegmentKind, FontCommandArg,
    ParsedSlashCommand, SlashCategory, SlashCommandSpec, TUI_SLASH_CATALOG, TuiPopup,
    build_context_command_output, build_context_command_output_for_width, build_context_readout,
    filter_slash_commands, parse_slash_command,
};
pub use conversation::{
    ConvLine, ConversationBuildInput, ConversationBuildOutput, LineHit, PendingBitlockerInfo,
    ScrollAnchor, build_conversation_lines,
};
pub use editor::{
    EditorInlinePrefixSpan, EditorPrefixKind, ImePreedit, MAX_BITLOCKER_PASSWORD_BYTES, TuiEditor,
    TuiSecretBuffer, WrappedEditorLine,
};
pub use engine::{
    CardBorderRow, ContextBarMeta, ContextBarPaintSeg, ConvVisibleRow, CursorVisualHint,
    MIN_TUI_COLS, MIN_TUI_ROWS, OverlayBoxRect, RowRenderMeta, ScrollToBottomBadge, TuiAction,
    TuiBitlockerModal, TuiEngine, TuiKey, TuiRenderContext, TuiScrollMode,
    default_thinking_level_for_levels,
};
pub use markdown::{MarkdownRenderedLine, render_markdown_lines, wrap_plain_text, wrap_spans};
pub use ratatui::buffer::Buffer as CellBuffer;
pub use ratatui::style::{Color as CellColor, Modifier as CellModifier};
pub use selection::{CellSelection, HitAction, HitRegion, QueueOperation};
pub use status_bar::{
    StatusBarData, StatusCapacityMeta, render_status_bar, render_status_bar_with_meta,
};
pub use theme::{BrandingBannerPalette, ResolvedTuiTheme, Rgb, TuiPalette, icons};
pub use tree::{TreeKeyOutcome, TreeModalState, TuiTreeFilter, TuiTreePanel};
