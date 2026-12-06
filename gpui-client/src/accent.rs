//! The accent colors of the Svelte client (`src/lib/accent.ts`), applied to
//! gpui-component's theme: primary buttons, switches, focus rings and links.

use gpui_kit::component::theme::Theme;
use gpui_kit::{App, Hsla, rgb, white};

pub struct Accent {
    /// The name the node stores.
    pub name: &'static str,
    pub label: &'static str,
    accent: u32,
    hover: u32,
    light: u32,
    light_hover: u32,
}

impl Accent {
    pub fn color(&self) -> Hsla {
        rgb(self.accent).into()
    }
}

pub const ACCENTS: [Accent; 7] = [
    Accent {
        name: "red",
        label: "Terracotta",
        accent: 0xc24b3f,
        hover: 0xa83f35,
        light: 0xe9a89f,
        light_hover: 0xf2c7c1,
    },
    Accent {
        name: "purple",
        label: "Heather",
        accent: 0x8a6fc4,
        hover: 0x785fae,
        light: 0xc9bae8,
        light_hover: 0xded4f2,
    },
    Accent {
        name: "blue",
        label: "Slate Blue",
        accent: 0x4f7fc0,
        hover: 0x436ea9,
        light: 0xa9c2e4,
        light_hover: 0xc5d6ee,
    },
    Accent {
        name: "green",
        label: "Moss",
        accent: 0x5f9a5a,
        hover: 0x52874e,
        light: 0xb4d4ae,
        light_hover: 0xcce2c8,
    },
    Accent {
        name: "orange",
        label: "Ochre",
        accent: 0xd0853a,
        hover: 0xb97432,
        light: 0xeec69c,
        light_hover: 0xf4d9bb,
    },
    Accent {
        name: "pink",
        label: "Rose",
        accent: 0xc4628c,
        hover: 0xad547b,
        light: 0xe9b3c8,
        light_hover: 0xf1cbda,
    },
    Accent {
        name: "teal",
        label: "Verdigris",
        accent: 0x40978f,
        hover: 0x37847d,
        light: 0xa4d1cc,
        light_hover: 0xc0e0dc,
    },
];

/// The accent used until the user picks one, as in the Svelte client.
pub const DEFAULT_ACCENT: &str = "red";

/// The accent named `name`, or the default for an unknown name.
pub fn accent(name: &str) -> &'static Accent {
    ACCENTS
        .iter()
        .find(|accent| accent.name == name)
        .or_else(|| ACCENTS.iter().find(|accent| accent.name == DEFAULT_ACCENT))
        .expect("the default accent is listed")
}

/// Color the theme with the accent named `name`. Text on the accent is white, as the
/// Svelte client's `--text-on-accent`. `Theme::update` carries the colors into the
/// theme's tokens, which gpui-component's buttons read, and redraws every window.
pub fn apply(name: &str, cx: &mut App) {
    let accent = accent(name);
    let (color, hover): (Hsla, Hsla) = (rgb(accent.accent).into(), rgb(accent.hover).into());
    let (light, light_hover): (Hsla, Hsla) =
        (rgb(accent.light).into(), rgb(accent.light_hover).into());
    Theme::update(cx, |theme| {
        theme.primary = color;
        theme.primary_hover = hover;
        theme.primary_active = hover;
        theme.primary_foreground = white();
        theme.button_primary = color;
        theme.button_primary_hover = hover;
        theme.button_primary_active = hover;
        theme.button_primary_foreground = white();
        theme.ring = color;
        theme.link = light;
        theme.link_hover = light_hover;
        theme.link_active = light_hover;
    });
}
