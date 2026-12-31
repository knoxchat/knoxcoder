// Copyright (c) KnoxStudio. All rights reserved. Licensed under the GNU GPL-3.0 License.
//! Knox's own icons (`knoxGuiIcons.ts`), most of them from Lucide (ISC). They are drawn in one colour. The logos of the providers have theirs.

use std::sync::{Arc, LazyLock};

use gpui::{AnyElement, Image, ImageFormat, ImageSource, IntoElement, ObjectFit, Rgba, Styled, StyledImage, Svg, img, px, svg};

macro_rules! svg_file {
    ($attributes:literal, $view_box:literal, $shapes:literal) => {
        concat!("<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"", $view_box, "\" ", $attributes, ">", $shapes, "</svg>")
    };
}

/// Shapes that are drawn as lines, as thin lines, or filled.
macro_rules! shapes {
    (lines $view_box:literal $shapes:literal) => {
        svg_file!(r#"fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round""#, $view_box, $shapes)
    };
    (hairlines $view_box:literal $shapes:literal) => {
        svg_file!(r#"fill="none" stroke="currentColor" stroke-width="1" stroke-linecap="round" stroke-linejoin="round""#, $view_box, $shapes)
    };
    (shape $view_box:literal $shapes:literal) => {
        svg_file!(r#"fill="currentColor""#, $view_box, $shapes)
    };
}

macro_rules! icons {
    ($($name:ident $kind:ident $view_box:literal $shapes:literal)*) => {
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum Icon {
            $($name),*
        }

        impl Icon {
            #[cfg(test)]
            const ALL: &[Self] = &[$(Self::$name),*];

            fn file(self) -> &'static str {
                match self {
                    $(Self::$name => shapes!($kind $view_box $shapes)),*
                }
            }
        }
    };
}

impl Icon {
    /// The icon in a square of `size` pixels.
    pub fn draw(self, size: f32, color: Rgba) -> Svg {
        svg().data(self.file().as_bytes()).size(px(size)).flex_none().text_color(color)
    }

    /// By its name at Lucide, as `knox_view` gives it. A name that has none is a mistake, which the tests find.
    pub fn lucide(name: &str) -> Option<Self> {
        Some(match name {
            "activity" => Self::Activity,
            "alert-circle" => Self::AlertCircle,
            "alert-triangle" => Self::AlertTriangle,
            "archive" => Self::Archive,
            "bar-chart-3" => Self::BarChart3,
            "bookmark" => Self::Bookmark,
            "bot" => Self::Bot,
            "brain" => Self::Brain,
            "check" => Self::Check,
            "check-square" => Self::CheckSquare,
            "circle-check" => Self::CircleCheck,
            "circle-x" => Self::CircleX,
            "clipboard-list" => Self::ClipboardList,
            "clock" => Self::Clock,
            "compass" => Self::Compass,
            "cpu" => Self::Cpu,
            "crosshair" => Self::Crosshair,
            "database" => Self::Database,
            "download" => Self::Download,
            "external-link" => Self::ExternalLink,
            "eye" => Self::Eye,
            "file" => Self::File,
            "file-text" => Self::FileText,
            "folder-open" => Self::FolderOpen,
            "git-branch" => Self::GitBranch,
            "globe" => Self::Globe,
            "graph-nodes" => Self::GraphNodes,
            "hard-drive" => Self::HardDrive,
            "history" => Self::History,
            "info" => Self::Info,
            "layers" => Self::Layers,
            "lightbulb" => Self::Lightbulb,
            "link" => Self::Link,
            "message-circle-question" => Self::MessageCircleQuestion,
            "message-square" => Self::MessageSquare,
            "minus" => Self::Minus,
            "package" => Self::Package,
            "pin" => Self::Pin,
            "pin-off" => Self::PinOff,
            "plus" => Self::Plus,
            "refresh-cw" => Self::RefreshCw,
            "rotate-ccw" => Self::RotateCcw,
            "rotate-cw" => Self::RotateCw,
            "ruler" => Self::Ruler,
            "scroll-text" => Self::ScrollText,
            "search" => Self::Search,
            "settings" => Self::Settings,
            "share-2" => Self::Share2,
            "shield" => Self::Shield,
            "shield-alert" => Self::ShieldAlert,
            "shield-check" => Self::ShieldCheck,
            "sliders-horizontal" => Self::SlidersHorizontal,
            "square-pen" => Self::SquarePen,
            "star" => Self::Star,
            "tag" => Self::Tag,
            "target" => Self::Target,
            "timer" => Self::Timer,
            "trash-2" => Self::Trash2,
            "trending-up" => Self::TrendingUp,
            "wrench" => Self::Wrench,
            "zap" => Self::Zap,
            _ => return None,
        })
    }

    /// Of a context provider or a slash command, by its id with or without the slash (`getNamedIcon`).
    pub fn named(id: &str) -> Option<Self> {
        Some(match id.strip_prefix('/').unwrap_or(id) {
            "file" => Self::File,
            "code" => Self::SquareTerminal,
            "terminal" | "cmd" => Self::Terminal,
            "diff" | "commit" | "pr" => Self::GitBranch,
            "search" | "review" => Self::Search,
            "url" | "web" | "http" => Self::Globe,
            "open" => Self::FolderOpen,
            "problems" | "issue" => Self::AlertCircle,
            "folder" | "repo-map" => Self::Folder,
            "docs" | "changelog" => Self::FileText,
            "clipboard" => Self::ClipboardList,
            "database" | "postgres" => Self::Database,
            "debugger" => Self::AlertTriangle,
            "os" => Self::Cpu,
            "tree" => Self::FolderTree,
            "prompt-files" => Self::ScrollText,
            "memory" => Self::Brain,
            "trash" | "clear" => Self::Trash,
            "at" => Self::Hash,
            "autonomous" => Self::Bot,
            "share" => Self::Share2,
            "skills" => Self::Sparkles,
            "plan" => Self::ListChecks,
            "compact" => Self::Minimize2,
            _ => return None,
        })
    }
}

/// Of a provider of models.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Logo {
    KnoxChat,
    OpenRouter,
    OpenAi,
    Anthropic,
}

const OPEN_ROUTER: &str = r##"<svg width="1024" height="730" viewBox="0 0 1024 730" fill="none" xmlns="http://www.w3.org/2000/svg"><path d="M795.893 0C915.776 0 1012.95 97.9963 1012.95 218.88C1012.95 339.764 915.776 437.76 795.893 437.76L1011.2 654.869C1038.55 682.447 1019.18 729.6 980.504 729.6H361.77C161.97 729.6 0 566.273 0 364.8C0 163.327 161.97 0 361.77 0L795.893 0ZM361.77 145.92C241.89 145.92 144.708 243.916 144.708 364.8C144.708 485.684 241.89 583.68 361.77 583.68C481.649 583.68 578.831 485.684 578.831 364.8C578.831 243.916 481.649 145.92 361.77 145.92Z" fill="#C8FF00"/></svg>"##;

impl Logo {
    /// By the name of its file in `knox_view::models::add::Provider`.
    pub fn named(file: &str) -> Option<Self> {
        Some(match file {
            "knoxchat.png" => Self::KnoxChat,
            "openrouter.svg" => Self::OpenRouter,
            "openai.svg" => Self::OpenAi,
            "anthropic.svg" => Self::Anthropic,
            _ => return None,
        })
    }

    /// The logo in a square of `size` pixels. `color` is for those that have no colour of their own.
    pub fn draw(self, size: f32, color: Rgba) -> AnyElement {
        static KNOX_CHAT: LazyLock<Arc<Image>> =
            LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Png, include_bytes!("../assets/knoxchat.png").to_vec())));
        static ROUTER: LazyLock<Arc<Image>> = LazyLock::new(|| Arc::new(Image::from_bytes(ImageFormat::Svg, OPEN_ROUTER.into())));
        let picture = match self {
            Self::KnoxChat => &KNOX_CHAT,
            Self::OpenRouter => &ROUTER,
            Self::OpenAi => return Icon::OpenAi.draw(size, color).into_any_element(),
            Self::Anthropic => return Icon::Anthropic.draw(size, color).into_any_element(),
        };
        img(ImageSource::Image(LazyLock::force(picture).clone())).size(px(size)).flex_none().object_fit(ObjectFit::Contain).into_any_element()
    }
}

icons! {
    OpenAi shape "0 0 24 24" r#"<path d="M22.282 9.821a5.985 5.985 0 0 0-.516-4.91 6.046 6.046 0 0 0-6.51-2.9A6.065 6.065 0 0 0 4.981 4.18a5.985 5.985 0 0 0-3.998 2.9 6.046 6.046 0 0 0 .743 7.097 5.98 5.98 0 0 0 .51 4.911 6.051 6.051 0 0 0 6.515 2.9A5.985 5.985 0 0 0 13.26 24a6.056 6.056 0 0 0 5.772-4.206 5.99 5.99 0 0 0 3.997-2.9 6.056 6.056 0 0 0-.747-7.073zM13.26 22.43a4.476 4.476 0 0 1-2.876-1.04l.141-.081 4.779-2.758a.795.795 0 0 0 .392-.681v-6.737l2.02 1.168a.071.071 0 0 1 .038.052v5.583a4.504 4.504 0 0 1-4.494 4.494zM3.6 18.304a4.47 4.47 0 0 1-.535-3.014l.142.085 4.783 2.759a.771.771 0 0 0 .78 0l5.843-3.369v2.332a.08.08 0 0 1-.033.062L9.74 19.95a4.5 4.5 0 0 1-6.14-1.646zM2.34 7.896a4.485 4.485 0 0 1 2.366-1.973V11.6a.766.766 0 0 0 .388.676l5.815 3.355-2.02 1.168a.076.076 0 0 1-.071 0l-4.83-2.786A4.504 4.504 0 0 1 2.34 7.872zm16.597 3.855-5.833-3.387L15.119 7.2a.076.076 0 0 1 .071 0l4.83 2.791a4.494 4.494 0 0 1-.676 8.105v-5.678a.79.79 0 0 0-.407-.667zm2.01-3.023-.142-.085-4.774-2.782a.776.776 0 0 0-.785 0L9.409 9.23V6.897a.066.066 0 0 1 .028-.061l4.83-2.787a4.5 4.5 0 0 1 6.68 4.66zm-12.64 4.135-2.02-1.164a.08.08 0 0 1-.038-.057V6.075a4.5 4.5 0 0 1 7.375-3.453l-.142.08L8.704 5.46a.795.795 0 0 0-.393.681zm1.097-2.365 2.602-1.5 2.607 1.5v2.999l-2.597 1.5-2.607-1.5z"/>"#
    Anthropic shape "0 0 24 24" r#"<path fill-rule="evenodd" d="M13.827 3.52h3.603L24 20h-3.603l-6.57-16.48zm-7.258 0h3.767L16.906 20h-3.674l-1.343-3.461H5.017l-1.344 3.46H0L6.57 3.522zm4.132 9.959L8.453 7.687 6.205 13.48H10.7z"/>"#
    SquarePlus lines "0 0 24 24" r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="M8 12h8"/><path d="M12 8v8"/>"#
    Cpu lines "0 0 24 24" r#"<rect x="4" y="4" width="16" height="16" rx="2"/><rect x="9" y="9" width="6" height="6"/><path d="M9 2v2M15 2v2M9 20v2M15 20v2M2 9h2M2 15h2M20 9h2M20 15h2"/>"#
    SquarePen lines "0 0 24 24" r#"<path d="M12 3H5a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2v-7"/><path d="M18.375 2.625a1 1 0 0 1 3 3l-9.013 9.014a2 2 0 0 1-.853.505l-2.873.84a.5.5 0 0 1-.62-.62l.84-2.873a2 2 0 0 1 .506-.852z"/>"#
    ScrollText lines "0 0 24 24" r#"<path d="M15 12h-5M15 8h-5M19 17V5a2 2 0 0 0-2-2H4"/><path d="M8 21h12a2 2 0 0 0 2-2v-1a1 1 0 0 0-1-1H11a1 1 0 0 0-1 1v1a2 2 0 1 1-4 0V5a2 2 0 1 0-4 0v2a1 1 0 0 0 1 1h3"/>"#
    Wrench lines "0 0 24 24" r#"<path d="M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94l-3.76 3.76z"/>"#
    History lines "0 0 24 24" r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/><path d="M12 7v5l4 2"/>"#
    Settings lines "0 0 24 24" r#"<path d="M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z"/><circle cx="12" cy="12" r="3"/>"#
    ChevronsDown lines "0 0 24 24" r#"<path d="m7 6 5 5 5-5"/><path d="m7 13 5 5 5-5"/>"#
    ChevronsUpDown lines "0 0 24 24" r#"<path d="m7 15 5 5 5-5"/><path d="m7 9 5-5 5 5"/>"#
    ListChevronsUpDown lines "0 0 24 24" r#"<path d="M3 5h8"/><path d="M3 12h8"/><path d="M3 19h8"/><path d="m15 8 3-3 3 3"/><path d="m15 16 3 3 3-3"/>"#
    ListChevronsDownUp lines "0 0 24 24" r#"<path d="M3 5h8"/><path d="M3 12h8"/><path d="M3 19h8"/><path d="m15 5 3 3 3-3"/><path d="m15 19 3-3 3 3"/>"#
    ChevronDown lines "0 0 24 24" r#"<path d="m6 9 6 6 6-6"/>"#
    ChevronUp lines "0 0 24 24" r#"<path d="m18 15-6-6-6 6"/>"#
    ArrowRight lines "0 0 24 24" r#"<path d="M5 12h14"/><path d="m12 5 7 7-7 7"/>"#
    Search lines "0 0 24 24" r#"<circle cx="11" cy="11" r="8"/><path d="m21 21-4.3-4.3"/>"#
    SquareTerminal lines "0 0 24 24" r#"<rect x="3" y="3" width="18" height="18" rx="2"/><path d="m7 11 2-2-2-2"/><path d="M11 13h4"/>"#
    FileText lines "0 0 24 24" r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 9H8"/><path d="M16 13H8"/><path d="M16 17H8"/>"#
    FolderTree lines "0 0 24 24" r#"<path d="M20 10a1 1 0 0 0 1-1V6a1 1 0 0 0-1-1h-2.5a1 1 0 0 1-.8-.4l-.9-1.2A1 1 0 0 0 15 3h-2a1 1 0 0 0-.8.4l-.9 1.2a1 1 0 0 1-.8.4H9a1 1 0 0 0-1 1v3a1 1 0 0 0 1 1Z"/><path d="M20 21a1 1 0 0 0 1-1v-3a1 1 0 0 0-1-1h-2.9a1 1 0 0 1-.88-.55l-.42-.85a1 1 0 0 0-.88-.55H9a1 1 0 0 0-1 1v5a1 1 0 0 0 1 1Z"/><path d="M3 5.1A1 1 0 0 0 3 5v15a1 1 0 0 0 1 1h2.9a1 1 0 0 0 .88-.55l.42-.85a1 1 0 0 1 .88-.55H11"/>"#
    Brain lines "0 0 24 24" r#"<path d="M12 5a3 3 0 1 0-5.997.125 4 4 0 0 0-2.526 5.77 4 4 0 0 0 .556 6.588A4 4 0 1 0 12 18Z"/><path d="M12 5a3 3 0 1 1 5.997.125 4 4 0 0 1 2.526 5.77 4 4 0 0 1-.556 6.588A4 4 0 1 1 12 18Z"/><path d="M15 13a4.5 4.5 0 0 1-3-4 4.5 4.5 0 0 1-3 4"/><path d="M17.599 6.5a3 3 0 0 0 .399-1.375"/><path d="M6.003 5.125A3 3 0 0 0 6.401 6.5"/><path d="M3.077 10.96a4 4 0 0 1 .217-.24"/><path d="M20.706 10.72a4 4 0 0 1 .217.24"/>"#
    Globe lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><path d="M12 2a14.5 14.5 0 0 0 0 20 14.5 14.5 0 0 0 0-20"/><path d="M2 12h20"/>"#
    Check lines "0 0 24 24" r#"<path d="M20 6 9 17l-5-5"/>"#
    Plus lines "0 0 24 24" r#"<path d="M5 12h14"/><path d="M12 5v14"/>"#
    Trash lines "0 0 24 24" r#"<path d="M3 6h18"/><path d="M19 6v14c0 1-1 2-2 2H7c-1 0-2-1-2-2V6"/><path d="M8 6V4c0-1 1-2 2-2h4c1 0 2 1 2 2v2"/>"#
    Gear lines "0 0 24 24" r#"<circle cx="12" cy="12" r="3"/><path d="M12 1v2M12 21v2M4.22 4.22l1.42 1.42M18.36 18.36l1.42 1.42M1 12h2M21 12h2M4.22 19.78l1.42-1.42M18.36 5.64l1.42-1.42"/>"#
    AttachImage hairlines "0 0 24 24" r#"<path d="M15 8h.01M10 21H6a3 3 0 0 1-3-3V6a3 3 0 0 1 3-3h12a3 3 0 0 1 3 3v5"/><path d="m3 16l5-5c.928-.893 2.072-.893 3 0l1 1m2 9v-4a2 2 0 1 1 4 0v4m-4-2h4m3-4v6"/>"#
    AddContext hairlines "0 0 24 24" r#"<rect width="20" height="20" x="2" y="2" rx="2"/><path d="M14 17.7a6 6 0 1 1 4-5.7a2 2 0 0 1-4 0"/><circle cx="12" cy="12" r="2"/>"#
    Send shape "0 0 24 24" r#"<path d="M15.43 8.56949L10.744 15.1395C10.6422 15.282 10.5804 15.4492 10.5651 15.6236C10.5498 15.7981 10.5815 15.9734 10.657 16.1315L13.194 21.4425C13.2737 21.6097 13.3991 21.751 13.5557 21.8499C13.7123 21.9488 13.8938 22.0014 14.079 22.0015H14.117C14.3087 21.9941 14.4941 21.9307 14.6502 21.8191C14.8062 21.7075 14.9261 21.5526 14.995 21.3735L21.933 3.33649C22.0011 3.15918 22.0164 2.96594 21.977 2.78013C21.9376 2.59432 21.8452 2.4239 21.711 2.28949L15.43 8.56949Z"/><path opacity="0.5" d="M20.664 2.06648L2.62602 9.00148C2.44768 9.07085 2.29348 9.19082 2.1824 9.34663C2.07131 9.50244 2.00818 9.68731 2.00074 9.87853C1.99331 10.0697 2.04189 10.259 2.14054 10.4229C2.23919 10.5869 2.38359 10.7185 2.55601 10.8015L7.86601 13.3365C8.02383 13.4126 8.19925 13.4448 8.37382 13.4297C8.54839 13.4145 8.71565 13.3526 8.85801 13.2505L15.43 8.56548L21.711 2.28448C21.5762 2.15096 21.4055 2.05932 21.2198 2.02064C21.034 1.98196 20.8409 1.99788 20.664 2.06648Z"/>"#
    Cancel lines "0 0 24 24" r#"<path d="M6 6L18 18M6 18L18 6"/>"#
    ArrowUp lines "0 0 24 24" r#"<path d="m5 12 7-7 7 7"/><path d="M12 19V5"/>"#
    ArrowDown lines "0 0 24 24" r#"<path d="M12 5v14"/><path d="m19 12-7 7-7-7"/>"#
    ArrowLeft lines "0 0 24 24" r#"<path d="m12 19-7-7 7-7"/><path d="M19 12H5"/>"#
    ChevronRight lines "0 0 24 24" r#"<path d="m9 18 6-6-6-6"/>"#
    X lines "0 0 24 24" r#"<path d="M18 6 6 18"/><path d="m6 6 12 12"/>"#
    File lines "0 0 24 24" r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/>"#
    Folder lines "0 0 24 24" r#"<path d="M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z"/>"#
    Bookmark lines "0 0 24 24" r#"<path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z"/>"#
    ListPlus lines "0 0 24 24" r#"<path d="M16 5H3"/><path d="M16 12H3"/><path d="M11 19H3"/><path d="M21 16v6"/><path d="M18 19h6"/>"#
    FileInput lines "0 0 24 24" r#"<path d="M4 22h14a2 2 0 0 0 2-2V7l-5-5H6a2 2 0 0 0-2 2v4"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="m3 15 3 3 3-3"/><path d="M6 18v-7"/>"#
    Copy lines "0 0 24 24" r#"<path d="M7 9.667A2.667 2.667 0 0 1 9.667 7h8.666A2.667 2.667 0 0 1 21 9.667v8.666A2.667 2.667 0 0 1 18.333 21H9.667A2.667 2.667 0 0 1 7 18.333z"/><path d="M4.012 16.737A2 2 0 0 1 3 15V5c0-1.1.9-2 2-2h10c.75 0 1.158.385 1.5 1"/>"#
    CopyCheck shape "0 0 24 24" r#"<path d="M19 3H5c-1.1 0-2 .9-2 2v14c0 1.1.9 2 2 2h14c1.1 0 2-.9 2-2V5c0-1.1-.9-2-2-2m-8.29 13.29a.996.996 0 0 1-1.41 0L5.71 12.7a.996.996 0 1 1 1.41-1.41L10 14.17l6.88-6.88a.996.996 0 1 1 1.41 1.41z"/>"#
    RestoreHistory shape "2.5 3.5 19 18" r#"<path d="M12 21q-3.15 0-5.575-1.912T3.275 14.2q-.1-.375.15-.687t.675-.363q.4-.05.725.15t.45.6q.6 2.25 2.475 3.675T12 19q2.925 0 4.963-2.037T19 12t-2.037-4.962T12 5q-1.725 0-3.225.8T6.25 8H8q.425 0 .713.288T9 9t-.288.713T8 10H4q-.425 0-.712-.288T3 9V5q0-.425.288-.712T4 4t.713.288T5 5v1.35q1.275-1.6 3.113-2.475T12 3q1.875 0 3.513.713t2.85 1.924t1.925 2.85T21 12t-.712 3.513t-1.925 2.85t-2.85 1.925T12 21m0-7q-.825 0-1.412-.587T10 12t.588-1.412T12 10t1.413.588T14 12t-.587 1.413T12 14"/>"#
    ContinueGeneration shape "2 2 20 20" r#"<path d="M3 5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2zm8 1v8.5L7.5 11l-1.42 1.42L12 18.34l5.92-5.92L16.5 11L13 14.5V6z"/>"#
    TrashFilled shape "3 2 18 20" r#"<path d="M20 6h-4V5a3 3 0 0 0-3-3h-2a3 3 0 0 0-3 3v1H4a1 1 0 0 0 0 2h1v11a3 3 0 0 0 3 3h8a3 3 0 0 0 3-3V8h1a1 1 0 0 0 0-2M10 5a1 1 0 0 1 1-1h2a1 1 0 0 1 1 1v1h-4Zm7 14a1 1 0 0 1-1 1H8a1 1 0 0 1-1-1V8h10Z"/>"#
    Terminal lines "0 0 24 24" r#"<path d="m4 17 6-6-6-6"/><path d="M12 19h8"/>"#
    Sparkles lines "0 0 24 24" r#"<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/><path d="M4 17v2"/><path d="M5 18H3"/>"#
    FilePenLine lines "0 0 24 24" r#"<path d="m18 5-2.414-2.414A2 2 0 0 0 14.172 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2"/><path d="M21.378 12.626a1 1 0 0 0-3.004-3.004l-4.01 4.012a2 2 0 0 0-.506.854l-.837 2.87a.5.5 0 0 0 .62.62l2.87-.837a2 2 0 0 0 .854-.506z"/><path d="M8 18h1"/>"#
    TestTube lines "0 0 24 24" r#"<path d="M14.5 2v17.5c0 1.4-1.1 2.5-2.5 2.5h0c-1.4 0-2.5-1.1-2.5-2.5V2"/><path d="M8.5 2h7"/><path d="M14.5 16h-5"/>"#
    GitBranch lines "0 0 24 24" r#"<line x1="6" x2="6" y1="3" y2="15"/><circle cx="18" cy="6" r="3"/><circle cx="6" cy="18" r="3"/><path d="M18 9a9 9 0 0 1-9 9"/>"#
    Bot lines "0 0 24 24" r#"<path d="M12 8V4H8"/><rect width="16" height="12" x="4" y="8" rx="2"/><path d="M2 14h2"/><path d="M20 14h2"/><path d="M15 13v2"/><path d="M9 13v2"/>"#
    MessageCircleQuestion lines "0 0 24 24" r#"<path d="M7.9 20A9 9 0 1 0 4 16.1L2 22Z"/><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"/><path d="M12 17h.01"/>"#
    MessageSquare lines "0 0 24 24" r#"<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>"#
    CheckSquare lines "0 0 24 24" r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="m9 12 2 2 4-4"/>"#
    Square lines "0 0 24 24" r#"<rect width="18" height="18" x="3" y="3" rx="2"/>"#
    Minus lines "0 0 24 24" r#"<path d="M5 12h14"/>"#
    Pin lines "0 0 24 24" r#"<path d="M12 17v5"/><path d="M9 10.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V17h14v-1.76a2 2 0 0 0-1.11-1.79l-1.78-.9A2 2 0 0 1 15 10.76V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H8a2 2 0 0 0 0 4 1 1 0 0 1 1 1z"/>"#
    PinOff lines "0 0 24 24" r#"<path d="M12 17v5"/><path d="M15 9.34V7a1 1 0 0 1 1-1 2 2 0 0 0 0-4H7.89"/><path d="m2 2 20 20"/><path d="M9 9v1.76a2 2 0 0 1-1.11 1.79l-1.78.9A2 2 0 0 0 5 15.24V17h12"/>"#
    Target lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><circle cx="12" cy="12" r="6"/><circle cx="12" cy="12" r="2"/>"#
    ThumbsDown lines "0 0 24 24" r#"<path d="M17 14V2"/><path d="M9 18.12 10 14H4.17a2 2 0 0 1-1.92-2.56l2.33-8A2 2 0 0 1 6.5 2H20a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-2.76a2 2 0 0 0-1.79 1.11L12 22a3.13 3.13 0 0 1-3-3.88Z"/>"#
    ListChecks lines "0 0 24 24" r#"<path d="m3 17 2 2 4-4"/><path d="m3 7 2 2 4-4"/><path d="M13 6h8"/><path d="M13 12h8"/><path d="M13 18h8"/>"#
    Maximize2 lines "0 0 24 24" r#"<polyline points="15 3 21 3 21 9"/><polyline points="9 21 3 21 3 15"/><line x1="21" x2="14" y1="3" y2="10"/><line x1="3" x2="10" y1="21" y2="14"/>"#
    Share2 lines "0 0 24 24" r#"<circle cx="18" cy="5" r="3"/><circle cx="6" cy="12" r="3"/><circle cx="18" cy="19" r="3"/><line x1="8.59" x2="15.42" y1="13.51" y2="17.49"/><line x1="15.41" x2="8.59" y1="6.51" y2="10.49"/>"#
    Info lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><path d="M12 16v-4"/><path d="M12 8h.01"/>"#
    Download lines "0 0 24 24" r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="7 10 12 15 17 10"/><line x1="12" x2="12" y1="15" y2="3"/>"#
    Package lines "0 0 24 24" r#"<path d="M16.5 9.4 7.55 4.24"/><path d="M21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16z"/><polyline points="3.29 7 12 12 20.71 7"/><line x1="12" x2="12" y1="22" y2="12"/>"#
    AlertCircle lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><line x1="12" x2="12" y1="8" y2="12"/><line x1="12" x2="12.01" y1="16" y2="16"/>"#
    AlertTriangle lines "0 0 24 24" r#"<path d="m21.73 18-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
    Flag lines "0 0 24 24" r#"<path d="M4 15s1-1 4-1 5 2 8 2 4-1 4-1V3s-1 1-4 1-5-2-8-2-4 1-4 1z"/><line x1="4" x2="4" y1="22" y2="15"/>"#
    RotateCw lines "0 0 24 24" r#"<path d="M21 12a9 9 0 1 1-9-9c2.52 0 4.93 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/>"#
    ExternalLink lines "0 0 24 24" r#"<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>"#
    Link lines "0 0 24 24" r#"<path d="M10 13a5 5 0 0 0 7.54.54l3-3a5 5 0 0 0-7.07-7.07l-1.72 1.71"/><path d="M14 11a5 5 0 0 0-7.54-.54l-3 3a5 5 0 0 0 7.07 7.07l1.71-1.71"/>"#
    Layers lines "0 0 24 24" r#"<path d="m12.83 2.18a2 2 0 0 0-1.66 0L2.6 6.08a1 1 0 0 0 0 1.83l8.58 3.91a2 2 0 0 0 1.66 0l8.58-3.9a1 1 0 0 0 0-1.83Z"/><path d="m22 12.11-8.59 3.91a2 2 0 0 1-1.66 0L3.16 12.11"/><path d="m22 17.11-8.59 3.91a2 2 0 0 1-1.66 0L3.16 17.11"/>"#
    Monitor lines "0 0 24 24" r#"<rect width="20" height="14" x="2" y="3" rx="2"/><line x1="8" x2="16" y1="21" y2="21"/><line x1="12" x2="12" y1="17" y2="21"/>"#
    Activity lines "0 0 24 24" r#"<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>"#
    TrendingUp lines "0 0 24 24" r#"<polyline points="22 7 13.5 15.5 8.5 10.5 2 17"/><polyline points="16 7 22 7 22 13"/>"#
    CircleX lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><path d="m15 9-6 6"/><path d="m9 9 6 6"/>"#
    GitCommit lines "0 0 24 24" r#"<circle cx="12" cy="12" r="3"/><line x1="3" x2="9" y1="12" y2="12"/><line x1="15" x2="21" y1="12" y2="12"/>"#
    GitMerge lines "0 0 24 24" r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M6 21V9a9 9 0 0 0 9 9"/>"#
    Eye lines "0 0 24 24" r#"<path d="M2.062 12.348a1 1 0 0 1 0-.696 10.75 10.75 0 0 1 19.876 0 1 1 0 0 1 0 .696 10.75 10.75 0 0 1-19.876 0"/><circle cx="12" cy="12" r="3"/>"#
    Save lines "0 0 24 24" r#"<path d="M15.2 3a2 2 0 0 1 1.4.6l3.8 3.8a2 2 0 0 1 .6 1.4V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2z"/><path d="M17 21v-7a1 1 0 0 0-1-1H8a1 1 0 0 0-1 1v7"/><path d="M7 3v4a1 1 0 0 0 1 1h7"/>"#
    CircleCheck lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><path d="m9 12 2 2 4-4"/>"#
    Zap lines "0 0 24 24" r#"<path d="M4 14a1 1 0 0 1-.78-1.63l9.9-10.2a.5.5 0 0 1 .86.46l-1.92 6.02A1 1 0 0 0 13 10h7a1 1 0 0 1 .78 1.63l-9.9 10.2a.5.5 0 0 1-.86-.46l1.92-6.02A1 1 0 0 0 11 14z"/>"#
    BarChart3 lines "0 0 24 24" r#"<path d="M3 3v16a2 2 0 0 0 2 2h16"/><path d="M18 17V9"/><path d="M13 17V5"/><path d="M8 17v-3"/>"#
    ClipboardList lines "0 0 24 24" r#"<rect width="8" height="4" x="8" y="2" rx="1" ry="1"/><path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2"/><path d="M12 11h4"/><path d="M12 16h4"/><path d="M8 11h.01"/><path d="M8 16h.01"/>"#
    HardDrive lines "0 0 24 24" r#"<line x1="22" x2="2" y1="12" y2="12"/><path d="M5.45 5.11 2 12v6a2 2 0 0 0 2 2h16a2 2 0 0 0 2-2v-6l-3.45-6.89A2 2 0 0 0 16.76 4H7.24a2 2 0 0 0-1.79 1.11z"/><line x1="6" x2="6.01" y1="16" y2="16"/><line x1="10" x2="10.01" y1="16" y2="16"/>"#
    FolderOpen lines "0 0 24 24" r#"<path d="m6 14 1.5-2.9A2 2 0 0 1 9.24 10H20a2 2 0 0 1 1.94 2.5l-1.54 6a2 2 0 0 1-1.95 1.5H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h3.9a2 2 0 0 1 1.69.9l.81 1.2a2 2 0 0 0 1.67.9H18a2 2 0 0 1 2 2v2"/>"#
    Tag lines "0 0 24 24" r#"<path d="M12.586 2.586A2 2 0 0 0 11.172 2H4a2 2 0 0 0-2 2v7.172a2 2 0 0 0 .586 1.414l8.704 8.704a2.426 2.426 0 0 0 3.42 0l6.58-6.58a2.426 2.426 0 0 0 0-3.42z"/><circle cx="7.5" cy="7.5" r=".5" fill="currentColor" stroke="none"/>"#
    Lightbulb lines "0 0 24 24" r#"<path d="M15 14c.2-1 .7-1.7 1.5-2.5 1-.9 1.5-2.2 1.5-3.5A6 6 0 0 0 6 8c0 1 .2 2.2 1.5 3.5.7.7 1.3 1.5 1.5 2.5"/><path d="M9 18h6"/><path d="M10 22h4"/>"#
    Star lines "0 0 24 24" r#"<polygon points="12 2 15.09 8.26 22 9.27 17 14.14 18.18 21.02 12 17.77 5.82 21.02 7 14.14 2 9.27 8.91 8.26 12 2"/>"#
    Ruler lines "0 0 24 24" r#"<path d="M21.3 15.3a2.4 2.4 0 0 1 0 3.4l-2.6 2.6a2.4 2.4 0 0 1-3.4 0L2.7 8.7a2.41 2.41 0 0 1 0-3.4l2.6-2.6a2.41 2.41 0 0 1 3.4 0Z"/><path d="m14.5 12.5 2-2"/><path d="m11.5 9.5 2-2"/><path d="m8.5 6.5 2-2"/><path d="m17.5 15.5 2-2"/>"#
    Compass lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/>"#
    Minimize2 lines "0 0 24 24" r#"<polyline points="4 14 10 14 10 20"/><polyline points="20 10 14 10 14 4"/><line x1="14" x2="21" y1="10" y2="3"/><line x1="3" x2="10" y1="21" y2="14"/>"#
    Database lines "0 0 24 24" r#"<ellipse cx="12" cy="5" rx="9" ry="3"/><path d="M3 5V19A9 3 0 0 0 21 19V5"/><path d="M3 12A9 3 0 0 0 21 12"/>"#
    GraphNodes lines "0 0 24 24" r#"<circle cx="5" cy="6" r="3"/><circle cx="19" cy="6" r="3"/><circle cx="12" cy="18" r="3"/><path d="M7.5 8l4 7.5M16.5 8l-4 7.5"/>"#
    HeartPulse lines "0 0 24 24" r#"<path d="M19 14c1.49-1.46 3-3.21 3-5.5A5.5 5.5 0 0 0 16.5 3c-1.76 0-3 .5-4.5 2-1.5-1.5-2.74-2-4.5-2A5.5 5.5 0 0 0 2 8.5c0 2.3 1.5 4.05 3 5.5l7 7Z"/><path d="M3.22 12H9.5l.5-1 2 4.5 2-7 1.5 3.5h5.27"/>"#
    RotateCcw lines "0 0 24 24" r#"<path d="M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8"/><path d="M3 3v5h5"/>"#
    Calendar lines "0 0 24 24" r#"<path d="M8 2v4"/><path d="M16 2v4"/><rect width="18" height="18" x="3" y="4" rx="2"/><path d="M3 10h18"/>"#
    Hash lines "0 0 24 24" r#"<line x1="4" x2="20" y1="9" y2="9"/><line x1="4" x2="20" y1="15" y2="15"/><line x1="10" x2="8" y1="3" y2="21"/><line x1="16" x2="14" y1="3" y2="21"/>"#
    User lines "0 0 24 24" r#"<path d="M19 21v-2a4 4 0 0 0-4-4H9a4 4 0 0 0-4 4v2"/><circle cx="12" cy="7" r="4"/>"#
    Timer lines "0 0 24 24" r#"<line x1="10" x2="14" y1="2" y2="2"/><line x1="12" x2="15" y1="14" y2="11"/><circle cx="12" cy="14" r="8"/>"#
    SlidersHorizontal lines "0 0 24 24" r#"<line x1="21" x2="14" y1="4" y2="4"/><line x1="10" x2="3" y1="4" y2="4"/><line x1="21" x2="12" y1="12" y2="12"/><line x1="8" x2="3" y1="12" y2="12"/><line x1="21" x2="16" y1="20" y2="20"/><line x1="12" x2="3" y1="20" y2="20"/><line x1="14" x2="14" y1="2" y2="6"/><line x1="8" x2="8" y1="10" y2="14"/><line x1="16" x2="16" y1="18" y2="22"/>"#
    PanelLeftClose lines "0 0 24 24" r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/><path d="m16 15-3-3 3-3"/>"#
    PanelLeftOpen lines "0 0 24 24" r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M9 3v18"/><path d="m14 9 3 3-3 3"/>"#
    Columns2 lines "0 0 24 24" r#"<rect width="18" height="18" x="3" y="3" rx="2"/><path d="M12 3v18"/>"#
    GitCompare lines "0 0 24 24" r#"<circle cx="18" cy="18" r="3"/><circle cx="6" cy="6" r="3"/><path d="M13 6h3a2 2 0 0 1 2 2v7"/><path d="M11 18H8a2 2 0 0 1-2-2V9"/>"#
    Clock lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><polyline points="12 6 12 12 16 14"/>"#
    Loader2 lines "0 0 24 24" r#"<path d="M21 12a9 9 0 1 1-6.219-8.56"/>"#
    Type lines "0 0 24 24" r#"<polyline points="4 7 4 4 20 4 20 7"/><line x1="9" x2="15" y1="20" y2="20"/><line x1="12" x2="12" y1="4" y2="20"/>"#
    FileWarning lines "0 0 24 24" r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M12 9v4"/><path d="M12 17h.01"/>"#
    Shield lines "0 0 24 24" r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/>"#
    ShieldCheck lines "0 0 24 24" r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="m9 12 2 2 4-4"/>"#
    ShieldAlert lines "0 0 24 24" r#"<path d="M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z"/><path d="M12 8v4"/><path d="M12 16h.01"/>"#
    FileJson lines "0 0 24 24" r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M10 12a1 1 0 0 0-1 1v1a1 1 0 0 1-1 1 1 1 0 0 1 1 1v1a1 1 0 0 0 1 1"/><path d="M14 18a1 1 0 0 0 1-1v-1a1 1 0 0 1 1-1 1 1 0 0 1-1-1v-1a1 1 0 0 0-1-1"/>"#
    Archive lines "0 0 24 24" r#"<rect width="20" height="5" x="2" y="3" rx="1"/><path d="M4 8v11a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V8"/><path d="M10 12h4"/>"#
    WrapText lines "0 0 24 24" r#"<path d="M3 6h18"/><path d="M3 12h15a3 3 0 1 1 0 6h-4"/><path d="m16 16-2 2 2 2"/><path d="M3 18h7"/>"#
    Trash2 lines "0 0 24 24" r#"<path d="M10 11v6"/><path d="M14 11v6"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/><path d="M3 6h18"/><path d="M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2"/>"#
    SquareCheckBig lines "0 0 24 24" r#"<path d="M21 10.656V19a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h12.344"/><path d="m9 11 3 3L22 4"/>"#
    CircleCheckBig lines "0 0 24 24" r#"<path d="M21.801 10A10 10 0 1 1 17 3.335"/><path d="m9 11 3 3L22 4"/>"#
    Split lines "0 0 24 24" r#"<path d="M16 3h5v5"/><path d="M8 3H3v5"/><path d="M12 22v-8.3a4 4 0 0 0-1.172-2.872L3 3"/><path d="m15 9 6-6"/>"#
    RefreshCw lines "0 0 24 24" r#"<path d="M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8"/><path d="M21 3v5h-5"/><path d="M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16"/><path d="M8 16H3v5"/>"#
    Crosshair lines "0 0 24 24" r#"<circle cx="12" cy="12" r="10"/><line x1="22" x2="18" y1="12" y2="12"/><line x1="6" x2="2" y1="12" y2="12"/><line x1="12" x2="12" y1="6" y2="2"/><line x1="12" x2="12" y1="22" y2="18"/>"#
    FileDown lines "0 0 24 24" r#"<path d="M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z"/><path d="M14 2v4a2 2 0 0 0 2 2h4"/><path d="M12 18v-6"/><path d="m9 15 3 3 3-3"/>"#
    Upload lines "0 0 24 24" r#"<path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4"/><polyline points="17 8 12 3 7 8"/><line x1="12" x2="12" y1="3" y2="15"/>"#
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_icon_is_a_picture() {
        let renderer = gpui::SvgRenderer::new(std::sync::Arc::new(()));
        for icon in Icon::ALL {
            let picture = renderer.render_single_frame(icon.file().as_bytes(), 1.).unwrap_or_else(|error| panic!("{icon:?}: {error}"));
            let is_drawn = picture.as_bytes(0).is_some_and(|pixels| pixels.iter().any(|value| *value != 0));
            assert!(is_drawn, "{icon:?} is empty");
        }
        assert_eq!((Icon::named("/commit"), Icon::named("file"), Icon::named("nothing")), (Some(Icon::GitBranch), Some(Icon::File), None));
    }
}
