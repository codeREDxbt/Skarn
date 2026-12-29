//! Embedded monochrome Studio v3 SVG icons rendered via GPUI's native SVG pipeline.
//!
//! Monochrome Studio v3 icon paths (16×16 optical grid, 1.5px stroke, round caps & joins).

use std::borrow::Cow;
use std::time::Duration;

use gpui::{
    div, prelude::*, px, radians, svg, Animation, AnimationExt, AnyElement, AssetSource, Rgba,
    SharedString, Styled, Svg, Transformation,
};

/// I1 5-step monochrome icon optical scale.
#[allow(dead_code)]
pub const ICON_XS: f32 = 10.0;
pub const ICON_SM: f32 = 12.0;
pub const ICON_MD: f32 = 14.0;
pub const ICON_LG: f32 = 16.0;
pub const ICON_XL: f32 = 24.0;

/// Studio v3 monochrome icon identifiers used across Stages G3–G6.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum StudioIcon {
    Emblem,
    Sidebar,
    Search,
    Settings,
    Plus,
    ChevronDown,
    ChevronUp,
    ChevronRight,
    Copy,
    Check,
    Trash,
    Edit,
    Pin,
    Warning,
    Error,
    Spinner,
    Terminal,
    Folder,
    File,
    GitBranch,
    Spark,
    Lock,
    Close,
    Minimize,
    Maximize,
    Maximize2,
    Minimize2,
    Restore,
    Send,
    Stop,
    Shield,
    Code,
    Minus,
    Undo,
    Refresh,
    Files,
    Diff,
    Save,
    Play,
    Workflow,
    Globe,
    ArrowLeft,
    ArrowRight,
    Bell,
    Monitor,
    Tablet,
    Mobile,
    Image,
    PopOut,
    Bolt,
    Question,
    ChevronLeft,
    Unlock,
    Ban,
    PanelRight,
    Eraser,
    Download,
}

impl StudioIcon {
    pub const ALL: [Self; 57] = [
        Self::Emblem,
        Self::Sidebar,
        Self::Search,
        Self::Settings,
        Self::Plus,
        Self::ChevronDown,
        Self::ChevronUp,
        Self::ChevronRight,
        Self::Copy,
        Self::Check,
        Self::Trash,
        Self::Edit,
        Self::Pin,
        Self::Warning,
        Self::Error,
        Self::Spinner,
        Self::Terminal,
        Self::Folder,
        Self::File,
        Self::GitBranch,
        Self::Spark,
        Self::Lock,
        Self::Close,
        Self::Minimize,
        Self::Maximize,
        Self::Maximize2,
        Self::Minimize2,
        Self::Restore,
        Self::Send,
        Self::Stop,
        Self::Shield,
        Self::Code,
        Self::Minus,
        Self::Undo,
        Self::Refresh,
        Self::Files,
        Self::Diff,
        Self::Save,
        Self::Play,
        Self::Workflow,
        Self::Globe,
        Self::ArrowLeft,
        Self::ArrowRight,
        Self::Bell,
        Self::Monitor,
        Self::Tablet,
        Self::Mobile,
        Self::Image,
        Self::PopOut,
        Self::Bolt,
        Self::Question,
        Self::ChevronLeft,
        Self::Unlock,
        Self::Ban,
        Self::PanelRight,
        Self::Eraser,
        Self::Download,
    ];

    pub const fn path(self) -> &'static str {
        match self {
            Self::Emblem => "icons/emblem.svg",
            Self::Sidebar => "icons/sidebar.svg",
            Self::Search => "icons/search.svg",
            Self::Settings => "icons/settings.svg",
            Self::Plus => "icons/plus.svg",
            Self::ChevronDown => "icons/chevron-down.svg",
            Self::ChevronUp => "icons/chevron-up.svg",
            Self::ChevronRight => "icons/chevron-right.svg",
            Self::Copy => "icons/copy.svg",
            Self::Check => "icons/check.svg",
            Self::Trash => "icons/trash.svg",
            Self::Edit => "icons/edit.svg",
            Self::Pin => "icons/pin.svg",
            Self::Warning => "icons/warning.svg",
            Self::Error => "icons/error.svg",
            Self::Spinner => "icons/spinner.svg",
            Self::Terminal => "icons/terminal.svg",
            Self::Folder => "icons/folder.svg",
            Self::File => "icons/file.svg",
            Self::GitBranch => "icons/git-branch.svg",
            Self::Spark => "icons/spark.svg",
            Self::Lock => "icons/lock.svg",
            Self::Close => "icons/close.svg",
            Self::Minimize => "icons/minimize.svg",
            Self::Maximize => "icons/maximize.svg",
            Self::Maximize2 => "icons/maximize-2.svg",
            Self::Minimize2 => "icons/minimize-2.svg",
            Self::Restore => "icons/restore.svg",
            Self::Send => "icons/send.svg",
            Self::Stop => "icons/stop.svg",
            Self::Shield => "icons/shield.svg",
            Self::Code => "icons/code.svg",
            Self::Minus => "icons/minus.svg",
            Self::Undo => "icons/undo.svg",
            Self::Refresh => "icons/refresh.svg",
            Self::Files => "icons/files.svg",
            Self::Diff => "icons/diff.svg",
            Self::Save => "icons/save.svg",
            Self::Play => "icons/play.svg",
            Self::Workflow => "icons/workflow.svg",
            Self::Globe => "icons/globe.svg",
            Self::ArrowLeft => "icons/arrow-left.svg",
            Self::ArrowRight => "icons/arrow-right.svg",
            Self::Bell => "icons/bell.svg",
            Self::Monitor => "icons/monitor.svg",
            Self::Tablet => "icons/tablet.svg",
            Self::Mobile => "icons/mobile.svg",
            Self::Image => "icons/image.svg",
            Self::PopOut => "icons/pop-out.svg",
            Self::Bolt => "icons/bolt.svg",
            Self::Question => "icons/question.svg",
            Self::ChevronLeft => "icons/chevron-left.svg",
            Self::Unlock => "icons/unlock.svg",
            Self::Ban => "icons/ban.svg",
            Self::PanelRight => "icons/panel-right.svg",
            Self::Eraser => "icons/eraser.svg",
            Self::Download => "icons/download.svg",
        }
    }

    pub const fn svg_bytes(self) -> &'static [u8] {
        match self {
            Self::Emblem => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64" fill="none"><polygon points="29,5.75 8,18 8,46 29,58.25 29,47.26 36,43.26 36,37.74 22,29.74 22,17.26 29,13.26" fill="currentColor" fill-opacity="0.42"/><polygon points="35,5.75 56,18 56,46 35,58.25 35,50.74 42,46.74 42,34.26 28,26.26 28,20.74 35,16.74" fill="currentColor" fill-opacity="0.92"/><polyline points="32,4 32,15 25,19 25,28 39,36 39,45 32,49 32,60" fill="none" stroke="currentColor" stroke-width="5.3" stroke-linejoin="miter" stroke-linecap="butt"/></svg>"##,
            Self::Sidebar => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2 3 L 14 3 L 14 13 L 2 13 L 2 3 Z"/><path d="M 6.2 3 L 6.2 13"/></svg>"##,
            Self::Search => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 7 2.5 C 9.4853 2.5 11.5 4.5147 11.5 7 C 11.5 9.4853 9.4853 11.5 7 11.5 C 4.5147 11.5 2.5 9.4853 2.5 7 C 2.5 4.5147 4.5147 2.5 7 2.5 Z"/><path d="M 10.4 10.4 L 13.8 13.8"/></svg>"##,
            Self::Settings => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 3.3 L 8.78 1.85 L 9.64 2.02 L 9.87 3.69 L 10.46 3.99 L 11.32 4.68 L 12.9 4.2 L 13.39 4.93 L 12.37 6.27 L 12.57 6.9 L 12.7 8 L 14.15 8.78 L 13.98 9.64 L 12.31 9.87 L 12.01 10.46 L 11.32 11.32 L 11.8 12.9 L 11.07 13.39 L 9.73 12.37 L 9.1 12.57 L 8 12.7 L 7.22 14.15 L 6.36 13.98 L 6.13 12.31 L 5.54 12.01 L 4.68 11.32 L 3.1 11.8 L 2.61 11.07 L 3.63 9.73 L 3.43 9.1 L 3.3 8 L 1.85 7.22 L 2.02 6.36 L 3.69 6.13 L 3.99 5.54 L 4.68 4.68 L 4.2 3.1 L 4.93 2.61 L 6.27 3.63 L 6.9 3.43 L 8 3.3 Z"/><path d="M 8 6 C 9.1046 6 10 6.8954 10 8 C 10 9.1046 9.1046 10 8 10 C 6.8954 10 6 9.1046 6 8 C 6 6.8954 6.8954 6 8 6 Z"/></svg>"##,
            Self::Plus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 3 L 8 13 M 3 8 L 13 8"/></svg>"##,
            Self::ChevronDown => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4 6 L 8 10 L 12 6"/></svg>"##,
            Self::ChevronUp => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4 10 L 8 6 L 12 10"/></svg>"##,
            Self::ChevronRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 6 4 L 10 8 L 6 12"/></svg>"##,
            Self::Copy => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="5.5" y="5.5" width="8" height="8" rx="1"/><path d="M 10.5 5.5 L 10.5 3.5 C 10.5 2.95 10.05 2.5 9.5 2.5 L 3.5 2.5 C 2.95 2.5 2.5 2.95 2.5 3.5 L 2.5 9.5 C 2.5 10.05 2.95 10.5 3.5 10.5 L 5.5 10.5"/></svg>"##,
            Self::Check => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3.2 8.4 L 6.5 11.8 L 12.8 4.6"/></svg>"##,
            Self::Trash => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2.5 4.5 L 13.5 4.5"/><path d="M 5.8 4.5 L 5.8 3 L 10.2 3 L 10.2 4.5"/><path d="M 4.2 4.5 L 4.8 13 L 11.2 13 L 11.8 4.5"/></svg>"##,
            Self::Edit => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 11.2 2.2 L 13.8 4.8 L 6.4 12.2 L 3 13 L 3.8 9.6 L 11.2 2.2 Z"/></svg>"##,
            Self::Pin => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 6.2 2.4 L 12.2 2.4 L 10.6 6.2 L 13.4 8.8 L 2.6 8.8 L 5.4 6.2 L 3.8 2.4 L 6.2 2.4 Z"/><path d="M 8 8.8 L 8 14"/></svg>"##,
            Self::Warning => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 2.2 L 14.2 13 L 1.8 13 L 8 2.2 Z"/><path d="M 8 6.2 L 8 9.2"/><circle cx="8" cy="11.1" r="0.85" fill="currentColor" stroke="none"/></svg>"##,
            Self::Error => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.8"/><path d="M 8 4.8 L 8 8.6"/><circle cx="8" cy="11" r="0.85" fill="currentColor" stroke="none"/></svg>"##,
            Self::Spinner => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 2.5 A 5.5 5.5 0 1 1 2.8 9.8"/></svg>"##,
            Self::Terminal => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2 3 L 14 3 L 14 13 L 2 13 L 2 3 Z"/><path d="M 4.6 6 L 7 8 L 4.6 10 M 8.5 10 L 11.4 10"/></svg>"##,
            Self::Folder => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2 3.6 L 6.4 3.6 L 8 5.2 L 14 5.2 L 14 12.8 L 2 12.8 L 2 3.6 Z"/><path d="M 2 7.2 L 14 7.2"/></svg>"##,
            Self::File => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3.5 2 L 9.5 2 L 12.5 5 L 12.5 14 L 3.5 14 L 3.5 2 Z"/><path d="M 9.5 2 L 9.5 5 L 12.5 5"/></svg>"##,
            Self::GitBranch => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4.5 4.6 L 4.5 11.4"/><circle cx="4.5" cy="3.2" r="1.4"/><circle cx="4.5" cy="12.8" r="1.4"/><circle cx="11.5" cy="4.8" r="1.4"/><path d="M 11.5 6.3 C 11.5 9.2 4.5 8.2 4.5 11.2"/></svg>"##,
            Self::Spark => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 1.6 C 8.4 5.7 10.3 7.6 14.4 8 C 10.3 8.4 8.4 10.3 8 14.4 C 7.6 10.3 5.7 8.4 1.6 8 C 5.7 7.6 7.6 5.7 8 1.6 Z"/></svg>"##,
            Self::Lock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 5.2 7 L 5.2 4.8 C 5.2 3.1 6.4 2 8 2 C 9.6 2 10.8 3.1 10.8 4.8 L 10.8 7"/><path d="M 3.2 7 L 12.8 7 L 12.8 13.5 L 3.2 13.5 L 3.2 7 Z"/><path d="M 8 9.2 L 8 11.4"/></svg>"##,
            Self::Close => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4 4 L 12 12 M 12 4 L 4 12"/></svg>"##,
            Self::Minimize => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3.5 8 L 12.5 8"/></svg>"##,
            Self::Maximize => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3.5 3.5 L 12.5 3.5 L 12.5 12.5 L 3.5 12.5 L 3.5 3.5 Z"/></svg>"##,
            Self::Maximize2 => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 9.5 2.5 L 13.5 2.5 L 13.5 6.5"/><path d="M 13.5 2.5 L 9.2 6.8"/><path d="M 6.5 13.5 L 2.5 13.5 L 2.5 9.5"/><path d="M 2.5 13.5 L 6.8 9.2"/></svg>"##,
            Self::Minimize2 => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 10 2 L 10 6 L 14 6"/><path d="M 13.8 2.2 L 10 6"/><path d="M 6 14 L 6 10 L 2 10"/><path d="M 2.2 13.8 L 6 10"/></svg>"##,
            Self::Restore => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3 5.5 L 10.5 5.5 L 10.5 13 L 3 13 Z"/><path d="M 5.5 5.5 L 5.5 3 L 13 3 L 13 10.5 L 10.5 10.5"/></svg>"##,
            Self::Send => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 13 L 8 3 M 3.8 7.2 L 8 3 L 12.2 7.2"/></svg>"##,
            Self::Stop => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="currentColor"><rect x="4.5" y="4.5" width="7" height="7" rx="1"/></svg>"##,
            Self::Shield => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 1.8 L 13.5 3.8 L 13.5 7.8 C 13.5 11.2 11 13.4 8 14.3 C 5 13.4 2.5 11.2 2.5 7.8 L 2.5 3.8 L 8 1.8 Z"/><path d="M 8 5.2 L 8 8.3"/><circle cx="8" cy="10.4" r="0.85" fill="currentColor" stroke="none"/></svg>"##,
            Self::Code => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 5.4 4.5 L 2 8 L 5.4 11.5"/><path d="M 10.6 4.5 L 14 8 L 10.6 11.5"/><path d="M 9.2 3.2 L 6.8 12.8"/></svg>"##,
            Self::Minus => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3 8 L 13 8"/></svg>"##,
            Self::Undo => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3 6.5 L 6 3.5 M 3 6.5 L 6 9.5"/><path d="M 3 6.5 L 9.5 6.5 C 11.5 6.5 13 8 13 10 C 13 12 11.5 13.5 9.5 13.5 L 6.5 13.5"/></svg>"##,
            Self::Refresh => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 13.2 8 A 5.2 5.2 0 1 1 11.7 4.3"/><path d="M 13.2 2.5 L 13.2 5.5 L 10.2 5.5"/></svg>"##,
            Self::Files => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4.5 2 L 10.5 2 L 13 4.5 L 13 12 L 4.5 12 Z"/><path d="M 2.5 4.8 L 2.5 14 L 10.5 14"/></svg>"##,
            Self::Diff => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3 2.5 L 13 2.5 L 13 13.5 L 3 13.5 Z"/><path d="M 8 4.8 L 8 8.8 M 6 6.8 L 10 6.8 M 6 11 L 10 11"/></svg>"##,
            Self::Save => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2.5 2.5 L 11.2 2.5 L 13.5 4.8 L 13.5 13.5 L 2.5 13.5 Z"/><path d="M 5.2 2.5 L 5.2 6.2 L 10.5 6.2 L 10.5 2.5"/><path d="M 4.8 13.5 L 4.8 9.2 L 11.2 9.2 L 11.2 13.5"/></svg>"##,
            Self::Play => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4.5 3 L 12.5 8 L 4.5 13 Z"/></svg>"##,
            Self::Workflow => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="4.5" height="4" rx="1"/><rect x="9.5" y="2.5" width="4.5" height="4" rx="1"/><rect x="5.75" y="9.5" width="4.5" height="4" rx="1"/><path d="M 6.5 4.5 L 9.5 4.5 M 4.25 6.5 L 4.25 8 L 8 8 L 8 9.5 M 11.75 6.5 L 11.75 8 L 8 8"/></svg>"##,
            Self::Globe => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="6"/><path d="M 2.3 8 L 13.7 8"/><path d="M 8 2 C 9.8 3.8 10.6 5.9 10.6 8 C 10.6 10.1 9.8 12.2 8 14 C 6.2 12.2 5.4 10.1 5.4 8 C 5.4 5.9 6.2 3.8 8 2 Z"/></svg>"##,
            Self::ArrowLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 13 8 L 3.5 8 M 7.2 4.2 L 3.2 8 L 7.2 11.8"/></svg>"##,
            Self::ArrowRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 3 8 L 12.5 8 M 8.8 4.2 L 12.8 8 L 8.8 11.8"/></svg>"##,
            Self::Bell => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 4 6.5 C 4 4.1 5.8 2.2 8 2.2 C 10.2 2.2 12 4.1 12 6.5 L 12 10 L 13.5 11.8 L 2.5 11.8 L 4 10 Z"/><path d="M 6.6 12 C 6.6 13 7.2 13.8 8 13.8 C 8.8 13.8 9.4 13 9.4 12"/></svg>"##,
            Self::Monitor => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.8" width="12" height="8" rx="1"/><path d="M 5.5 13.2 L 10.5 13.2 M 8 10.8 L 8 13.2"/></svg>"##,
            Self::Tablet => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="3.5" y="1.8" width="9" height="12.4" rx="1.2"/><circle cx="8" cy="12" r="0.6" fill="currentColor" stroke="none"/></svg>"##,
            Self::Mobile => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="4.8" y="1.8" width="6.4" height="12.4" rx="1.2"/><path d="M 7.1 12.1 L 8.9 12.1"/></svg>"##,
            Self::Image => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="2.5" width="12" height="11" rx="1.2"/><circle cx="5.5" cy="6" r="1.2"/><path d="M 2.5 11.5 L 6.2 7.8 L 9 10.6 L 11 8.6 L 13.5 11.5"/></svg>"##,
            Self::PopOut => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 9.5 2.5 L 13.5 2.5 L 13.5 6.5"/><path d="M 7 9 L 13.5 2.5"/><path d="M 12 9 L 12 12.5 C 12 13.05 11.55 13.5 11 13.5 L 3.5 13.5 C 2.95 13.5 2.5 13.05 2.5 12.5 L 2.5 5 C 2.5 4.45 2.95 4 3.5 4 L 7 4"/></svg>"##,
            Self::Bolt => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 9 1.5 L 3.2 9 L 7.8 9 L 6.8 14.5 L 12.8 7 L 8.2 7 L 9 1.5 Z"/></svg>"##,
            Self::Question => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.8"/><path d="M 6.1 6.3 C 6.1 5.1 7 4.4 8.1 4.4 C 9.2 4.4 10 5.1 10 6.1 C 10 7.1 9 7.5 8.2 8 C 8 8.2 8 8.5 8 9"/><circle cx="8" cy="11.2" r="0.8" fill="currentColor" stroke="none"/></svg>"##,
            Self::ChevronLeft => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 10 4 L 6 8 L 10 12"/></svg>"##,
            Self::Unlock => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 5.2 7 L 5.2 4.8 C 5.2 3.1 6.4 2 8 2 C 9.3 2 10.4 2.7 10.7 3.8"/><path d="M 3.2 7 L 12.8 7 L 12.8 13.5 L 3.2 13.5 L 3.2 7 Z"/><path d="M 8 9.2 L 8 11.4"/></svg>"##,
            Self::Ban => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><circle cx="8" cy="8" r="5.8"/><path d="M 3.9 3.9 L 12.1 12.1"/></svg>"##,
            Self::PanelRight => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2 3 L 14 3 L 14 13 L 2 13 L 2 3 Z"/><path d="M 9.8 3 L 9.8 13"/></svg>"##,
            Self::Eraser => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 2.5 13 L 13.5 13"/><path d="M 3.2 9.4 L 8.9 3.7 C 9.5 3.1 10.5 3.1 11.1 3.7 L 12.8 5.4 C 13.4 6 13.4 7 12.8 7.6 L 7.4 13 L 4.8 13 L 3.2 11.4 C 2.6 10.8 2.6 10 3.2 9.4 Z"/><path d="M 6.2 6.4 L 9.8 10"/></svg>"##,
            Self::Download => br##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M 8 2.5 L 8 10.2"/><path d="M 4.8 7.2 L 8 10.4 L 11.2 7.2"/><path d="M 2.5 11.5 L 2.5 12.8 C 2.5 13.2 2.8 13.5 3.2 13.5 L 12.8 13.5 C 13.2 13.5 13.5 13.2 13.5 12.8 L 13.5 11.5"/></svg>"##,
        }
    }
}

/// Zero-IO GPUI `AssetSource` serving all embedded Studio v3 monochrome SVGs.
pub struct StudioAssetSource;

impl AssetSource for StudioAssetSource {
    fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
        let bytes = StudioIcon::ALL
            .iter()
            .find(|ic| ic.path() == path)
            .map(|ic| Cow::Borrowed(ic.svg_bytes()));
        Ok(bytes)
    }

    fn list(&self, path: &str) -> gpui::Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        let items = StudioIcon::ALL
            .iter()
            .filter(|ic| prefix.is_empty() || ic.path().starts_with(prefix))
            .map(|ic| SharedString::from(ic.path()))
            .collect();
        Ok(items)
    }
}

/// Render a monochrome Studio v3 SVG icon tinted with `color` at `size_px × size_px`.
pub fn icon(kind: StudioIcon, size_px: f32, color: Rgba) -> Svg {
    svg()
        .path(kind.path())
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .text_color(color)
}

/// Render `StudioIcon::Spinner` rotating continuously strictly when `active && !reduce_motion`.
/// Emits zero animation ticks when idle or when reduced motion is enabled.
pub fn spinner_icon(
    id: impl Into<SharedString>,
    size_px: f32,
    color: Rgba,
    active: bool,
    reduce_motion: bool,
) -> AnyElement {
    if !active || reduce_motion {
        return icon(StudioIcon::Spinner, size_px, color).into_any_element();
    }
    let anim_id = id.into();
    div()
        .id(anim_id.clone())
        .w(px(size_px))
        .h(px(size_px))
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .child(icon(StudioIcon::Spinner, size_px, color).with_animation(
            SharedString::from(format!("{anim_id}-spin")),
            Animation::new(Duration::from_millis(900)).repeat_synced(),
            |el, delta| {
                el.with_transformation(Transformation::rotate(radians(
                    delta * std::f32::consts::TAU,
                )))
            },
        ))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_16x16_icons_use_uniform_1_5px_round_stroke() {
        for ic in StudioIcon::ALL {
            if matches!(ic, StudioIcon::Emblem | StudioIcon::Stop) {
                continue;
            }
            let text = std::str::from_utf8(ic.svg_bytes()).expect("valid utf8");
            assert!(
                text.contains(r#"viewBox="0 0 16 16""#),
                "{ic:?} missing 16x16 viewBox"
            );
            assert!(
                text.contains(r#"stroke-width="1.5""#),
                "{ic:?} stroke-width != 1.5: {text}"
            );
            assert!(
                text.contains(r#"stroke-linecap="round""#),
                "{ic:?} missing round stroke-linecap"
            );
            assert!(
                text.contains(r#"stroke-linejoin="round""#),
                "{ic:?} missing round stroke-linejoin"
            );
        }
        // Emblem keeps its 64x64 mineral geometry with boosted stroke matching ~1.5px at 18px.
        let emblem = std::str::from_utf8(StudioIcon::Emblem.svg_bytes()).expect("valid utf8");
        assert!(emblem.contains(r#"stroke-width="5.3""#));
    }

    #[test]
    fn asset_source_serves_every_embedded_svg_icon() {
        let source = StudioAssetSource;
        let listed = source.list("icons").expect("list icons");
        assert_eq!(listed.len(), StudioIcon::ALL.len());

        for ic in StudioIcon::ALL {
            let loaded = source
                .load(ic.path())
                .expect("load ok")
                .expect("svg present");
            let text = std::str::from_utf8(&loaded).expect("valid utf8");
            assert!(text.starts_with("<svg"), "invalid svg for {:?}", ic);
            assert!(text.ends_with("</svg>"), "unclosed svg for {:?}", ic);
        }
        assert!(source.load("icons/does-not-exist.svg").unwrap().is_none());
    }
}
