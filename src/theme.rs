//! Appearance: every visual decision the user can change, and the colours it resolves to.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

use gpui::{App, Background, Global, Hsla, Pixels, Rgba, linear_color_stop, linear_gradient, px, rgb, rgba};
use serde::{Deserialize, Serialize};

/// Declares a choice the studio can show: variants, their labels and a stable order.
macro_rules! choice {
    ($(#[$m:meta])* $name:ident { $($(#[$vm:meta])* $v:ident = $label:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name { $($(#[$vm])* $v),+ }
        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$v),+];
            pub fn label(self) -> &'static str { match self { $($name::$v => $label),+ } }
        }
    };
}
pub(crate) use choice;

choice!(Style { #[default] WhatsApp = "WhatsApp", WhatsAppIos = "WhatsApp iPhone", IMessage = "iMessage", Telegram = "Telegram", Signal = "Signal",
    Messenger = "Messenger", Discord = "Discord", Slack = "Slack", Tern = "Tern" });
choice!(Mode { #[default] System = "System", Light = "Light", Dark = "Dark" });
choice!(Palette { #[default] WhatsApp = "WhatsApp", IMessage = "iMessage", Telegram = "Telegram", Signal = "Signal",
    Messenger = "Messenger", Discord = "Discord", Slack = "Slack", Tern = "Tern", Graphite = "Graphite", Midnight = "Midnight",
    Rose = "Rose", Paper = "Paper" });
choice!(
    /// The outline of a message.
    BubbleShape { #[default] TopTail = "Top tail", Curl = "Bottom tail", Notch = "Notched", Round = "Rounded",
        Stack = "Stacked", Outline = "Outlined", Flat = "No bubble" });
choice!(Side { Left = "Left", #[default] Right = "Right" });
choice!(Density { Compact = "Compact", #[default] Cozy = "Cozy", Roomy = "Roomy" });
choice!(AvatarShape { #[default] Circle = "Circle", Squircle = "Squircle", Square = "Square" });
choice!(AvatarIn { Never = "Never", #[default] Groups = "In groups", Always = "Always" });
choice!(TimePlace { #[default] Inside = "Inside", Below = "Below", Hover = "On hover" });
choice!(Ticks { #[default] Checks = "Checks", Circles = "Circles", Words = "Words", Hidden = "Hidden" });
choice!(ReactionPlace { #[default] Edge = "On the edge", Corner = "Top corner", Row = "Row below" });
choice!(Wallpaper { #[default] Doodle = "Doodle", Dots = "Dots", Grid = "Grid", Gradient = "Gradient", Plain = "Plain", Image = "Picture" });
choice!(ComposerStyle { #[default] Capsule = "Capsule", Boxed = "Boxed", Flush = "Flush" });
choice!(
    /// What floats over the conversation is made of.
    Material { #[default] Solid = "Solid", Frosted = "Frosted glass", Liquid = "Liquid glass" });
choice!(ListStyle { #[default] Inset = "Inset", Edge = "Edge to edge", Cards = "Cards" });
choice!(NavStyle { #[default] Rail = "Icon rail", Labels = "Labels", Bottom = "Bottom bar" });
choice!(Controls { #[default] Windows = "Windows", Mac = "macOS" });
choice!(TypingStyle { #[default] Bounce = "Bounce", Pulse = "Pulse", Wave = "Wave", Text = "Text only" });
choice!(
    /// How something enters. `Grow` is for what is opened from somewhere: it comes out of that place.
    Effect { None = "None", Fade = "Fade", #[default] Rise = "Rise", Slide = "Slide", Spring = "Spring", Unfold = "Unfold", Grow = "Grow" });
choice!(
    /// How movement speeds up and settles. The first three are the springs of Apple's own interfaces.
    Easing { #[default] Apple = "Apple", Snappy = "Apple snappy", Bouncy = "Apple bouncy", Soft = "Soft landing",
        Standard = "Material", EaseInOut = "Ease in and out", Linear = "Linear", Custom = "Custom" });
choice!(
    /// Whose emoji are drawn. Only the first is built in; see `emoji.rs` for where the others come from.
    EmojiSet { #[default] Twemoji = "Twemoji", Noto = "Google Noto", OpenMoji = "OpenMoji", Windows = "Windows", Apple = "Apple",
        Custom = "Your own" });
choice!(ReduceMotion { #[default] System = "Follow Windows", Always = "Always", Never = "Never" });

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Motion {
    pub incoming: Effect,
    pub outgoing: Effect,
    pub chat_open: Effect,
    pub chat_list: Effect,
    pub popover: Effect,
    /// What opens in the middle of the window.
    pub dialog: Effect,
    pub panel: Effect,
    pub viewer: Effect,
    pub reaction: Effect,
    /// Short messages and indicators in the corner.
    pub toast: Effect,
    pub typing: TypingStyle,
    /// Older messages glide up to make room for a new one instead of jumping.
    pub flow: bool,
    pub easing: Easing,
    /// The control points of a CSS `cubic-bezier`, for [`Easing::Custom`].
    pub curve: [f32; 4],
    /// 0.5 is half speed, 2.0 is twice as fast.
    pub speed: f32,
    pub reduce: ReduceMotion,
}

impl Default for Motion {
    fn default() -> Self {
        Self {
            incoming: Effect::Rise,
            outgoing: Effect::Spring,
            chat_open: Effect::Fade,
            chat_list: Effect::None,
            popover: Effect::Grow,
            dialog: Effect::Grow,
            panel: Effect::Slide,
            viewer: Effect::Grow,
            reaction: Effect::Spring,
            toast: Effect::Slide,
            typing: TypingStyle::Bounce,
            flow: true,
            easing: Easing::Apple,
            curve: [0.32, 0.72, 0., 1.],
            speed: 1.0,
            reduce: ReduceMotion::System,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub mode: Mode,
    pub palette: Palette,
    pub accent: Option<u32>,
    pub bubble: BubbleShape,
    pub gradient: bool,
    pub own_side: Side,
    pub radius: f32,
    /// Widest a bubble gets, as a share of the conversation.
    pub width: f32,
    pub density: Density,
    pub list_density: Density,
    pub text_size: f32,
    pub avatar_shape: AvatarShape,
    pub avatars: AvatarIn,
    pub time: TimePlace,
    pub ticks: Ticks,
    pub reactions: ReactionPlace,
    pub wallpaper: Wallpaper,
    pub wallpaper_strength: f32,
    pub wallpaper_image: Option<String>,
    pub composer: ComposerStyle,
    pub material: Material,
    /// How much can be seen through liquid glass, from 0 to 1.
    pub clarity: f32,
    pub list: ListStyle,
    pub nav: NavStyle,
    pub controls: Controls,
    pub coloured_names: bool,
    pub big_emoji: bool,
    pub emoji: EmojiSet,
    /// The font file or the folder of pictures for [`EmojiSet::Custom`].
    pub emoji_file: Option<String>,
    pub translucent: bool,
    pub motion: Motion,
}

impl Default for Appearance {
    fn default() -> Self {
        Style::WhatsApp.appearance()
    }
}

impl Style {
    /// A complete look in the manner of one app; every part can then be changed on its own.
    pub fn appearance(self) -> Appearance {
        let base = Appearance {
            mode: Mode::System,
            palette: Palette::WhatsApp,
            accent: None,
            bubble: BubbleShape::TopTail,
            gradient: false,
            own_side: Side::Right,
            radius: 10.,
            width: 0.66,
            density: Density::Cozy,
            list_density: Density::Cozy,
            text_size: 14.,
            avatar_shape: AvatarShape::Circle,
            avatars: AvatarIn::Groups,
            time: TimePlace::Inside,
            ticks: Ticks::Checks,
            reactions: ReactionPlace::Edge,
            wallpaper: Wallpaper::Doodle,
            wallpaper_strength: 0.5,
            wallpaper_image: None,
            composer: ComposerStyle::Capsule,
            material: Material::Solid,
            clarity: 0.5,
            list: ListStyle::Inset,
            nav: NavStyle::Rail,
            controls: Controls::Windows,
            coloured_names: true,
            big_emoji: true,
            emoji: EmojiSet::Twemoji,
            emoji_file: None,
            translucent: false,
            motion: Motion::default(),
        };
        match self {
            Style::WhatsApp => base,
            Style::WhatsAppIos => Appearance { bubble: BubbleShape::Curl, radius: 17., nav: NavStyle::Bottom, ..base },
            Style::IMessage => Appearance {
                palette: Palette::IMessage,
                bubble: BubbleShape::Curl,
                gradient: true,
                radius: 18.,
                width: 0.6,
                time: TimePlace::Hover,
                ticks: Ticks::Words,
                reactions: ReactionPlace::Corner,
                wallpaper: Wallpaper::Plain,
                coloured_names: false,
                motion: Motion { incoming: Effect::Spring, typing: TypingStyle::Pulse, ..Motion::default() },
                ..base
            },
            Style::Telegram => Appearance {
                palette: Palette::Telegram,
                bubble: BubbleShape::Notch,
                gradient: true,
                radius: 14.,
                wallpaper: Wallpaper::Gradient,
                composer: ComposerStyle::Flush,
                list: ListStyle::Edge,
                motion: Motion { chat_open: Effect::Slide, typing: TypingStyle::Wave, ..Motion::default() },
                ..base
            },
            Style::Signal => Appearance {
                palette: Palette::Signal,
                bubble: BubbleShape::Round,
                radius: 18.,
                ticks: Ticks::Circles,
                wallpaper: Wallpaper::Plain,
                ..base
            },
            Style::Messenger => Appearance {
                palette: Palette::Messenger,
                bubble: BubbleShape::Stack,
                gradient: true,
                radius: 18.,
                avatars: AvatarIn::Always,
                time: TimePlace::Hover,
                ticks: Ticks::Circles,
                wallpaper: Wallpaper::Plain,
                coloured_names: false,
                motion: Motion { incoming: Effect::Slide, ..Motion::default() },
                ..base
            },
            Style::Discord => Appearance {
                mode: Mode::Dark,
                palette: Palette::Discord,
                bubble: BubbleShape::Flat,
                own_side: Side::Left,
                radius: 8.,
                width: 0.9,
                avatars: AvatarIn::Always,
                time: TimePlace::Inside,
                ticks: Ticks::Hidden,
                reactions: ReactionPlace::Row,
                wallpaper: Wallpaper::Plain,
                composer: ComposerStyle::Boxed,
                motion: Motion { incoming: Effect::Fade, outgoing: Effect::Fade, typing: TypingStyle::Pulse, ..Motion::default() },
                ..base
            },
            Style::Slack => Appearance {
                mode: Mode::Light,
                palette: Palette::Slack,
                bubble: BubbleShape::Flat,
                own_side: Side::Left,
                radius: 8.,
                width: 0.9,
                density: Density::Compact,
                avatar_shape: AvatarShape::Squircle,
                avatars: AvatarIn::Always,
                ticks: Ticks::Hidden,
                reactions: ReactionPlace::Row,
                wallpaper: Wallpaper::Plain,
                composer: ComposerStyle::Boxed,
                nav: NavStyle::Labels,
                motion: Motion { incoming: Effect::Fade, outgoing: Effect::Fade, typing: TypingStyle::Text, ..Motion::default() },
                ..base
            },
            Style::Tern => Appearance {
                palette: Palette::Tern,
                bubble: BubbleShape::Round,
                radius: 14.,
                avatar_shape: AvatarShape::Squircle,
                wallpaper: Wallpaper::Dots,
                wallpaper_strength: 0.35,
                time: TimePlace::Inside,
                list: ListStyle::Inset,
                ..base
            },
        }
    }
}

/// Changes one conversation makes to the global look.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ChatLook {
    pub palette: Option<Palette>,
    pub accent: Option<u32>,
    pub bubble: Option<BubbleShape>,
    pub wallpaper: Option<Wallpaper>,
    pub wallpaper_image: Option<String>,
}

#[derive(Clone, Debug)]
pub struct Tokens {
    pub window: Hsla,
    pub rail: Hsla,
    pub sidebar: Hsla,
    pub panel: Hsla,
    pub popover: Hsla,
    pub field: Hsla,
    pub hover: Hsla,
    pub press: Hsla,
    pub selected: Hsla,
    pub selected_text: Hsla,
    pub line: Hsla,
    pub text: Hsla,
    pub text2: Hsla,
    pub text3: Hsla,
    pub accent: Hsla,
    /// The accent as the ground of a label, which `accent_text` can be read on.
    pub fill: Hsla,
    pub accent_text: Hsla,
    /// Accent dark or light enough to be read as text on `sidebar`.
    pub accent_ink: Hsla,
    pub own: Hsla,
    pub own_to: Hsla,
    pub own_text: Hsla,
    pub own_text2: Hsla,
    pub other: Hsla,
    pub other_text: Hsla,
    pub other_text2: Hsla,
    pub chat: Hsla,
    pub chat_to: Hsla,
    pub doodle: Hsla,
    pub link: Hsla,
    pub own_link: Hsla,
    pub read: Hsla,
    pub danger: Hsla,
    pub warning: Hsla,
    /// The strip that offers a new version, and the ink on it: the same in every palette, so that people know it.
    pub sun: Hsla,
    pub sun_text: Hsla,
    pub sun_text2: Hsla,
    pub shade: Hsla,
}

/// The resolved look the interface draws with.
#[derive(Clone, Debug)]
pub struct Look {
    pub a: Appearance,
    pub t: Tokens,
    pub dark: bool,
    pub still: bool,
    /// Its quiet colours are for what lies on glass.
    pub on_glass: bool,
}

/// The look, and the same for what lies on glass.
pub struct LookGlobal(Look, Look);
impl Global for LookGlobal {}
impl LookGlobal {
    pub fn new(look: Look) -> Self {
        let on_glass = look.on_glass();
        Self(look, on_glass)
    }
}

thread_local! {
    /// Set while something is made that lies on glass.
    pub static ON_GLASS: Cell<bool> = const { Cell::new(false) };
}

pub trait ActiveLook {
    fn look(&self) -> &Look;
}
impl ActiveLook for App {
    fn look(&self) -> &Look {
        let LookGlobal(plain, on_glass) = self.global();
        if ON_GLASS.get() { on_glass } else { plain }
    }
}

/// Set when this computer draws without a graphics card. Glass would take most of each frame there, so everything
/// stays solid.
pub static PLAIN: AtomicBool = AtomicBool::new(false);

/// How light a pane of glass is at least when the look is light, and at most when it is dark.
pub const GLASS_LIGHT: f32 = 0.72;
pub const GLASS_DARK: f32 = 0.32;

fn c(v: u32) -> Hsla {
    rgb(v).into()
}
fn ca(v: u32) -> Hsla {
    rgba(v).into()
}

pub fn luminance(color: Hsla) -> f32 {
    let Rgba { r, g, b, .. } = color.into();
    let f = |v: f32| if v <= 0.03928 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) };
    0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b)
}

pub fn contrast(a: Hsla, b: Hsla) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// Black or white, whichever reads better on `on`.
pub fn ink_on(on: Hsla) -> Hsla {
    if contrast(on, c(0xffffff)) >= 3.0 { c(0xffffff) } else { c(0x10181c) }
}

/// Moves `color` lighter or darker until it is readable on `on`.
pub fn readable(color: Hsla, on: Hsla, ratio: f32) -> Hsla {
    let up = luminance(on) < 0.2;
    let mut out = color;
    for _ in 0..24 {
        if contrast(out, on) >= ratio {
            break;
        }
        out.l = (out.l + if up { 0.03 } else { -0.03 }).clamp(0., 1.);
    }
    out
}

/// `fg` as it looks on `on`, when some of that shows through.
fn flat(fg: Hsla, on: Hsla) -> Hsla {
    let (f, b): (Rgba, Rgba) = (fg.into(), on.into());
    let mix = |f: f32, b: f32| f * fg.a + b * (1. - fg.a);
    Rgba { r: mix(f.r, b.r), g: mix(f.g, b.g), b: mix(f.b, b.b), a: 1. }.into()
}

/// Ink that lets as much of its ground through as `opacity` says, or less where it could not be read otherwise.
fn faint(ink: Hsla, on: Hsla, opacity: f32, ratio: f32) -> Hsla {
    let mut out = ink.opacity(opacity);
    while out.a < 1. && contrast(flat(out, on), on) < ratio {
        out.a = (out.a + 0.01).min(1.);
    }
    out
}

/// A ground deep enough for its text, when that is white. One with dark text on it is light enough as it is.
fn grounded(ground: Hsla, text: Hsla, ratio: f32) -> Hsla {
    let mut out = ground;
    while luminance(text) > 0.5 && contrast(text, out) < ratio && out.l > 0. {
        out.l -= 0.005;
    }
    out
}

/// The few colours a palette really decides; the rest is derived so every palette is complete.
struct Seed {
    accent: u32,
    own: u32,
    own_to: u32,
    own_text: u32,
    other: u32,
    chat: u32,
    chat_to: u32,
    sidebar: u32,
    rail: u32,
    panel: u32,
    text: u32,
}

fn seed(p: Palette, dark: bool) -> Seed {
    macro_rules! s {
        ($accent:literal, $own:literal, $own_to:literal, $own_text:literal, $other:literal, $chat:literal, $chat_to:literal, $side:literal, $rail:literal, $panel:literal, $text:literal) => {
            Seed { accent: $accent, own: $own, own_to: $own_to, own_text: $own_text, other: $other, chat: $chat,
                chat_to: $chat_to, sidebar: $side, rail: $rail, panel: $panel, text: $text }
        };
    }
    match (p, dark) {
        //                               accent    own       own_to    own_text  other     chat      chat_to   sidebar   rail      panel     text
        (Palette::WhatsApp, false) => s!(0x1daa61, 0xd9fdd3, 0xd0f9c8, 0x111b21, 0xffffff, 0xf4efe8, 0xece4d9, 0xffffff, 0xf5f4f2, 0xffffff, 0x111b21),
        (Palette::WhatsApp, true) => s!(0x21c063, 0x144d37, 0x115740, 0xe9f2ec, 0x242626, 0x141616, 0x1a1e1c, 0x161717, 0x1d1f1f, 0x161717, 0xf2f4f3),
        (Palette::IMessage, false) => s!(0x0a7cff, 0x0a7cff, 0x0a66dc, 0xffffff, 0xe9e9eb, 0xffffff, 0xf5f6f8, 0xf6f6f7, 0xececee, 0xfbfbfc, 0x1c1c1e),
        (Palette::IMessage, true) => s!(0x0a84ff, 0x0a7cff, 0x0a60d0, 0xffffff, 0x2c2c2e, 0x1c1c1e, 0x222225, 0x242426, 0x2a2a2d, 0x1e1e20, 0xf5f5f7),
        (Palette::Telegram, false) => s!(0x3390ec, 0xe7fcd3, 0xdcf7c5, 0x0f1a10, 0xffffff, 0xc5d9a4, 0x86b597, 0xffffff, 0xf1f3f5, 0xffffff, 0x0f1419),
        (Palette::Telegram, true) => s!(0x6ab3f3, 0x2f6ea5, 0x3f5fa8, 0xffffff, 0x182533, 0x0e1621, 0x172a3f, 0x17212b, 0x0e1621, 0x17212b, 0xf5f8fa),
        (Palette::Signal, false) => s!(0x2c6bed, 0x2c6bed, 0x2c6bed, 0xffffff, 0xe9e9e9, 0xffffff, 0xf4f6fb, 0xf6f6f6, 0xeeeeee, 0xffffff, 0x1b1b1b),
        (Palette::Signal, true) => s!(0x5b8def, 0x2c5fd0, 0x2c5fd0, 0xffffff, 0x303133, 0x1b1c1f, 0x20242c, 0x222326, 0x1b1c1f, 0x1b1c1f, 0xf6f6f6),
        (Palette::Messenger, false) => s!(0x0866ff, 0x0a7cff, 0x7a48f5, 0xffffff, 0xf0f0f1, 0xffffff, 0xf7f5ff, 0xffffff, 0xf3f4f6, 0xffffff, 0x080809),
        (Palette::Messenger, true) => s!(0x4599ff, 0x0a78f5, 0x7045e0, 0xffffff, 0x303030, 0x1a1a1c, 0x211d2b, 0x1f1f21, 0x18181a, 0x1f1f21, 0xf2f4f7),
        (Palette::Discord, false) => s!(0x5865f2, 0x5865f2, 0x5865f2, 0xffffff, 0xebedf2, 0xffffff, 0xf5f6fa, 0xf2f3f5, 0xe3e5e8, 0xffffff, 0x2e3338),
        (Palette::Discord, true) => s!(0x7983f5, 0x4752c4, 0x4752c4, 0xffffff, 0x383a40, 0x313338, 0x2f3140, 0x2b2d31, 0x1e1f22, 0x313338, 0xf2f3f5),
        (Palette::Slack, false) => s!(0x611f69, 0xf3e8f4, 0xeedff0, 0x1d1c1d, 0xf6f6f6, 0xffffff, 0xfaf7fb, 0xf9f3fa, 0x4a154b, 0xffffff, 0x1d1c1d),
        (Palette::Slack, true) => s!(0xc58bcd, 0x4b2a4f, 0x4b2a4f, 0xf8f2f8, 0x2a2c30, 0x1a1d21, 0x231f27, 0x221d24, 0x19171d, 0x1a1d21, 0xf1f1f2),
        (Palette::Tern, false) => s!(0xd9482b, 0x22333b, 0x2b424c, 0xf7f3ec, 0xffffff, 0xeef0ee, 0xe4e9e8, 0xf8f8f6, 0xeceeec, 0xf8f8f6, 0x17232a),
        (Palette::Tern, true) => s!(0xff7657, 0x35505c, 0x3d5f6d, 0xf4f1ea, 0x20292e, 0x12191d, 0x172228, 0x171f24, 0x10171b, 0x171f24, 0xeef2f3),
        (Palette::Graphite, false) => s!(0x3a3d42, 0x3f434a, 0x34383f, 0xffffff, 0xffffff, 0xeeeff1, 0xe3e5e8, 0xf8f8f9, 0xececee, 0xf8f8f9, 0x1b1d20),
        (Palette::Graphite, true) => s!(0xc3c7ce, 0x4a4e56, 0x41454d, 0xffffff, 0x2a2c30, 0x17181a, 0x1e2023, 0x1e1f22, 0x151618, 0x1e1f22, 0xf0f1f3),
        (Palette::Midnight, false) => s!(0x3557d6, 0x3557d6, 0x2a45b0, 0xffffff, 0xffffff, 0xe9edf9, 0xdce3f6, 0xf7f8fd, 0xe9ecf8, 0xf7f8fd, 0x141a33),
        (Palette::Midnight, true) => s!(0x7d9bff, 0x2f49a8, 0x263c91, 0xf3f6ff, 0x141a2b, 0x05070d, 0x0b1020, 0x080b14, 0x000000, 0x080b14, 0xe8ecf8),
        (Palette::Rose, false) => s!(0xc93a6b, 0xfbdce6, 0xf9d1de, 0x3a1524, 0xffffff, 0xf8f0f2, 0xf3e4e9, 0xfffbfc, 0xf8eff2, 0xfffbfc, 0x2b1a21),
        (Palette::Rose, true) => s!(0xf27da2, 0x74304a, 0x672841, 0xffeef3, 0x2f2429, 0x1b1417, 0x24191e, 0x221a1e, 0x191215, 0x221a1e, 0xf8eef1),
        (Palette::Paper, false) => s!(0x7a5a2f, 0xe9dcc3, 0xe4d5b8, 0x2d2416, 0xfffdf7, 0xf5efe2, 0xeee5d3, 0xfbf7ee, 0xf1eadb, 0xfbf7ee, 0x2d2416),
        (Palette::Paper, true) => s!(0xd6b27a, 0x574527, 0x4e3e23, 0xfaf1de, 0x2c2822, 0x1a1814, 0x221f19, 0x211e19, 0x181612, 0x211e19, 0xf3ecdf),
    }
}

const SUN: u32 = 0xffca45;
const SUN_INK: u32 = 0x2b1f04;

impl Tokens {
    fn new(p: Palette, dark: bool, accent: Option<u32>) -> Self {
        let s = seed(p, dark);
        let recolour = accent.is_some();
        let accent = c(accent.unwrap_or(s.accent));
        let ink = c(s.text);
        let sidebar = c(s.sidebar);
        let (own, own_to, own_text) = if recolour {
            // A custom accent recolours own messages as well, at a depth text stays readable on.
            let own = if dark { Hsla { l: accent.l.min(0.36), s: accent.s * 0.8, ..accent } } else { accent };
            (own, Hsla { l: (own.l - 0.05).max(0.), ..own }, ink_on(own))
        } else {
            (c(s.own), c(s.own_to), c(s.own_text))
        };
        // White on a blue bubble reads as well as it does on Apple's own.
        let (own, own_to) = (grounded(own, own_text, 4.), grounded(own_to, own_text, 4.));
        let field = ink.opacity(if dark { 0.085 } else { 0.055 });
        let accent_text = ink_on(accent);
        let other = c(s.other);
        let other_text = c(s.text);
        let popover = if dark { Hsla { l: sidebar.l + 0.045, ..sidebar } } else { c(0xffffff) };
        Tokens {
            window: sidebar,
            rail: c(s.rail),
            sidebar,
            panel: c(s.panel),
            popover,
            field,
            hover: ink.opacity(if dark { 0.06 } else { 0.045 }),
            press: ink.opacity(if dark { 0.11 } else { 0.085 }),
            selected: ink.opacity(if dark { 0.12 } else { 0.085 }),
            selected_text: ink,
            line: ink.opacity(if dark { 0.10 } else { 0.09 }),
            text: ink,
            // Small print has to be readable in a field as well, which is the least favourable ground.
            text2: faint(ink, flat(field, sidebar), if dark { 0.66 } else { 0.72 }, 5.5),
            text3: faint(ink, flat(field, if dark { popover } else { sidebar }), if dark { 0.50 } else { 0.57 }, 4.5),
            accent,
            fill: grounded(accent, accent_text, 4.5),
            accent_text,
            accent_ink: readable(accent, sidebar, 4.5),
            own,
            own_to,
            own_text,
            // White on a colour cannot be much quieter than the text itself.
            own_text2: faint(own_text, own, 0.68, (contrast(own_text, own) * 0.9).min(4.5)),
            other,
            other_text,
            other_text2: faint(other_text, other, if dark { 0.58 } else { 0.6 }, 4.5),
            chat: c(s.chat),
            chat_to: c(s.chat_to),
            // Printed on the paper, not laid over it: the ground's own hue, much deeper or paler.
            doodle: Hsla { s: c(s.chat).s.min(0.5), l: if dark { 0.9 } else { 0.3 }, ..c(s.chat) },
            link: readable(c(if dark { 0x53bdeb } else { 0x0b6bcb }), other, 4.5),
            own_link: readable(c(if dark { 0x7fd0f5 } else { 0x0b6bcb }), own, 4.5),
            read: readable(c(0x34b7f1), own, 3.0),
            danger: if dark { c(0xff6961) } else { c(0xd12f2f) },
            warning: if dark { c(0xf5b84c) } else { c(0xa86400) },
            sun: c(SUN),
            sun_text: c(SUN_INK),
            sun_text2: faint(c(SUN_INK), c(SUN), 0.74, 5.),
            shade: ca(if dark { 0x00000099 } else { 0x0000005c }),
        }
    }
}

impl Look {
    pub fn resolve(a: &Appearance, system_dark: bool, system_still: bool) -> Self {
        let dark = match a.mode {
            Mode::System => system_dark,
            Mode::Light => false,
            Mode::Dark => true,
        };
        let still = match a.motion.reduce {
            ReduceMotion::System => system_still,
            ReduceMotion::Always => true,
            ReduceMotion::Never => false,
        };
        let mut a = a.clone();
        if PLAIN.load(Ordering::Relaxed) {
            a.material = Material::Solid;
        }
        Look { t: Tokens::new(a.palette, dark, a.accent), a, dark, still, on_glass: false }
    }

    /// This look with one conversation's own changes.
    pub fn with_chat(&self, over: &ChatLook) -> Self {
        let mut a = self.a.clone();
        if let Some(p) = over.palette {
            a.palette = p;
            a.accent = None;
        }
        if over.accent.is_some() {
            a.accent = over.accent;
        }
        if let Some(b) = over.bubble {
            a.bubble = b;
        }
        if let Some(w) = over.wallpaper {
            a.wallpaper = w;
        }
        if over.wallpaper_image.is_some() {
            a.wallpaper_image = over.wallpaper_image.clone();
        }
        let chat = Tokens::new(a.palette, self.dark, a.accent);
        let look = Look { t: chat, a, dark: self.dark, still: self.still, on_glass: false };
        if self.on_glass { look.on_glass() } else { look }
    }

    /// The same look for what lies on glass. Anything may shine through that, so quiet words are as strong as
    /// they have to be on the least favourable ground the glass lets through.
    pub fn on_glass(&self) -> Self {
        let mut out = self.clone();
        out.on_glass = self.a.material != Material::Solid;
        if out.on_glass && !self.on_glass {
            // A little beyond the limit: a colour is not quite as light as a grey that looks like it.
            let grey = if self.dark { GLASS_DARK + 0.02 } else { GLASS_LIGHT - 0.03 };
            let (t, on) = (&mut out.t, Hsla { h: 0., s: 0., l: grey, a: 1. });
            t.text2 = faint(t.text, on, t.text2.a, 5.5);
            t.text3 = faint(t.text, on, t.text3.a, 4.5);
            for ink in [&mut t.accent_ink, &mut t.link, &mut t.danger, &mut t.warning] {
                *ink = readable(*ink, on, 4.);
            }
        }
        out
    }

    pub fn own_fill(&self) -> Background {
        if self.a.gradient && self.t.own != self.t.own_to {
            linear_gradient(180., linear_color_stop(self.t.own, 0.), linear_color_stop(self.t.own_to, 1.))
        } else {
            self.t.own.into()
        }
    }

    pub fn row_height(&self) -> Pixels {
        px(match self.a.list_density {
            Density::Compact => 50.,
            Density::Cozy => 66.,
            Density::Roomy => 78.,
        })
    }
    pub fn row_avatar(&self) -> Pixels {
        px(match self.a.list_density {
            Density::Compact => 34.,
            Density::Cozy => 46.,
            Density::Roomy => 52.,
        })
    }
    pub fn avatar_radius(&self, size: Pixels) -> Pixels {
        match self.a.avatar_shape {
            AvatarShape::Circle => size / 2.,
            AvatarShape::Squircle => size * 0.3,
            AvatarShape::Square => px(4.),
        }
    }
    /// Space between two messages of one run, and between runs.
    pub fn gaps(&self) -> (Pixels, Pixels) {
        match self.a.density {
            Density::Compact => (px(1.), px(6.)),
            Density::Cozy => (px(2.), px(10.)),
            Density::Roomy => (px(4.), px(16.)),
        }
    }

    /// A steady colour for a person, legible on `on`.
    pub fn person(&self, id: &str, on: Hsla) -> Hsla {
        const HUES: [f32; 10] = [0.02, 0.07, 0.12, 0.38, 0.46, 0.53, 0.60, 0.72, 0.83, 0.93];
        let hash = id.bytes().fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(b as u32));
        let hue = HUES[hash as usize % HUES.len()];
        readable(Hsla { h: hue, s: 0.62, l: if self.dark { 0.68 } else { 0.42 }, a: 1. }, on, 4.5)
    }
}

pub const ACCENTS: &[(&str, u32)] = &[
    ("Green", 0x1daa61), ("Teal", 0x0f8f8c), ("Blue", 0x0a7cff), ("Indigo", 0x4b5bd7), ("Violet", 0x8a4fd3),
    ("Pink", 0xd6407f), ("Red", 0xd63c3c), ("Orange", 0xd9661b), ("Amber", 0xb98200), ("Slate", 0x52616b),
];

#[cfg(test)]
mod tests {
    use super::*;

    /// Text must stay readable whatever is combined, so check every palette in both modes.
    #[test]
    fn every_palette_is_legible() {
        for &p in Palette::ALL {
            for dark in [false, true] {
                let t = Tokens::new(p, dark, None);
                let field = flat(t.field, t.sidebar);
                for (what, fg, bg, min) in [
                    ("text", t.text, t.sidebar, 7.0),
                    ("text2", t.text2, t.sidebar, 5.5),
                    ("text3", t.text3, t.sidebar, 4.5),
                    ("text3 on a card", t.text3, t.popover, 4.5),
                    ("text3 in a field", t.text3, field, 4.45),
                    // As much as Apple gives white on its blue.
                    ("own", t.own_text, t.own, 3.99),
                    ("own at the end", t.own_text, t.own_to, 3.99),
                    ("own meta", t.own_text2, t.own, 3.55),
                    ("other", t.other_text, t.other, 7.0),
                    ("other meta", t.other_text2, t.other, 4.5),
                    ("accent ink", t.accent_ink, t.sidebar, 4.45),
                    ("a label on the accent", t.accent_text, t.fill, 4.49),
                    ("link", t.link, t.other, 4.45),
                    ("danger", t.danger, t.panel, 4.4),
                ] {
                    let r = contrast(flat(fg, bg), bg);
                    assert!(r >= min, "{p:?} dark={dark} {what}: {r:.2} < {min}");
                }
            }
        }
    }

    #[test]
    fn the_strip_of_a_new_version_is_legible_and_always_the_same() {
        let of = |t: &Tokens| [t.sun, t.sun_text, t.sun_text2];
        let first = of(&Tokens::new(Palette::WhatsApp, false, None));
        for &p in Palette::ALL {
            for (dark, accent) in [(false, None), (true, None), (true, Some(0xd63c3c))] {
                let t = Tokens::new(p, dark, accent);
                assert_eq!(of(&t), first, "{p:?} dark={dark}");
                for (what, ink, on) in [("text", t.sun_text, t.sun), ("text2", flat(t.sun_text2, t.sun), t.sun), ("a button", t.sun, t.sun_text)] {
                    let r = contrast(ink, on);
                    assert!(r >= 4.5, "{what}: {r:.2}");
                }
            }
        }
    }

    /// Whatever shines through, the glass is no darker or lighter than its limit, and text on it can be read there.
    #[test]
    fn text_on_glass_is_legible_at_its_worst() {
        for &p in Palette::ALL {
            for dark in [false, true] {
                let a = Appearance { palette: p, material: Material::Liquid, mode: if dark { Mode::Dark } else { Mode::Light }, ..Appearance::default() };
                let look = Look::resolve(&a, dark, false).on_glass();
                let worst = Hsla { h: 0., s: 0., l: if dark { GLASS_DARK } else { GLASS_LIGHT }, a: 1. };
                let t = &look.t;
                for (what, ink, min) in [("text", t.text, 6.), ("text2", t.text2, 5.4), ("text3", t.text3, 4.5), ("accent", t.accent_ink, 3.9), ("danger", t.danger, 3.9)] {
                    let r = contrast(flat(ink, worst), worst);
                    assert!(r >= min, "{p:?} dark={dark} {what} on glass: {r:.2} < {min}");
                }
                assert_eq!(look.with_chat(&ChatLook::default()).t.text3, t.text3, "a chat's own look stays readable as well");
            }
        }
        let solid = Look::resolve(&Appearance::default(), false, false);
        assert_eq!(solid.on_glass().t.text3, solid.t.text3);
    }

    #[test]
    fn custom_accents_keep_own_text_readable() {
        for (name, v) in ACCENTS {
            for dark in [false, true] {
                let t = Tokens::new(Palette::WhatsApp, dark, Some(*v));
                assert!(contrast(t.own_text, t.own) >= 3.9, "{name} dark={dark}");
                assert!(contrast(t.accent_text, t.fill) >= 4.45, "{name} dark={dark}");
            }
        }
    }

    #[test]
    fn appearance_survives_unknown_and_missing_fields() {
        let a: Appearance = serde_json::from_str(r#"{"bubble":"Curl","future":1}"#).unwrap();
        assert_eq!(a.bubble, BubbleShape::Curl);
        assert_eq!(a.palette, Palette::WhatsApp);
        for &s in Style::ALL {
            let a = s.appearance();
            let json = serde_json::to_string(&a).unwrap();
            assert_eq!(serde_json::from_str::<Appearance>(&json).unwrap(), a);
        }
    }
}
