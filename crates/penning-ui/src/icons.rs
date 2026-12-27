use gpui_kit::{Hsla, Styled, Svg, px, svg};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Bell,
    Chamber,
    Check,
    Clear,
    Down,
    Download,
    Favourite,
    Favourites,
    Folder,
    Key,
    Maximize,
    Minimize,
    Play,
    Plus,
    Reset,
    Restore,
    Running,
    Search,
    Settings,
    Sort,
    Stop,
    Tools,
    Trash,
}

impl Icon {
    fn shapes(self) -> &'static str {
        match self {
            Self::Bell => {
                r#"<path d="M3.6 6.8a4.4 4.4 0 0 1 8.8 0v2.6l1.4 2H2.2l1.4-2zM6.7 13.8h2.6"/>"#
            }
            Self::Chamber => {
                r#"<path d="M8 1.5l5.8 3.2v6.6L8 14.5l-5.8-3.2V4.7zM2.2 4.7L8 8l5.8-3.3M8 8v6.5"/>"#
            }
            Self::Check => r#"<path d="M3 8.5l3.4 3.4L13 4.8"/>"#,
            Self::Clear => r#"<path d="M4 4l8 8M12 4l-8 8"/>"#,
            Self::Download => r#"<path d="M8 2.5v7.5M4.8 7L8 10.2 11.2 7M3 13.3h10"/>"#,
            Self::Down => r#"<path d="M4 6l4 4 4-4"/>"#,
            Self::Favourite => {
                r#"<path d="M8.0 1.8L9.8 6.1L14.4 6.4L10.9 9.4L11.9 13.9L8.0 11.5L4.1 13.9L5.1 9.4L1.6 6.4L6.2 6.1z" fill="black"/>"#
            }
            Self::Favourites => {
                r#"<path d="M8.0 1.8L9.8 6.1L14.4 6.4L10.9 9.4L11.9 13.9L8.0 11.5L4.1 13.9L5.1 9.4L1.6 6.4L6.2 6.1z"/>"#
            }
            Self::Folder => r#"<path d="M1.8 4h4.2l1.4 1.7h6.8v6.8H1.8z"/>"#,
            Self::Key => r#"<circle cx="5" cy="11" r="2.8"/><path d="M7 9l6-6M10.5 5.5l2 2"/>"#,
            Self::Maximize => r#"<rect x="3.5" y="3.5" width="9" height="9" rx="1"/>"#,
            Self::Minimize => r#"<path d="M3.5 8h9"/>"#,
            Self::Play => r#"<path d="M5 3.2v9.6l8-4.8z" fill="black" stroke="none"/>"#,
            Self::Plus => r#"<path d="M8 3v10M3 8h10"/>"#,
            Self::Reset => {
                r#"<path d="M3 6.5h6.2a3.6 3.6 0 0 1 0 7.2H6"/><path d="M6 3.4L2.9 6.5 6 9.6"/>"#
            }
            Self::Restore => {
                r#"<rect x="2.8" y="5.4" width="7.8" height="7.8" rx="1"/><path d="M5.6 2.8h6.6a1 1 0 0 1 1 1v6.6"/>"#
            }
            Self::Running => r#"<path d="M1.5 8h3.2l2-5.5 2.7 11 2-5.5h3.1"/>"#,
            Self::Search => r#"<circle cx="7" cy="7" r="4.5"/><path d="M10.5 10.5L14 14"/>"#,
            Self::Settings => {
                r#"<path d="M2 5h7M13.2 5H14M2 11h.8M7 11h7"/><circle cx="11.1" cy="5" r="1.9"/><circle cx="4.9" cy="11" r="1.9"/>"#
            }
            Self::Sort => r#"<path d="M2.5 4h11M2.5 8h7.5M2.5 12h4"/>"#,
            Self::Tools => {
                r#"<path d="M9.3 2.2a3.9 3.9 0 0 0-3.4 5.3L2.3 11.1a1.85 1.85 0 0 0 2.6 2.6l3.6-3.6a3.9 3.9 0 0 0 5.2-4.6L11.1 8 8 4.9z"/>"#
            }
            Self::Trash => {
                r#"<path d="M2.5 4.2h11M6 4V2.4h4V4M4 4.2l.7 9.3h6.6l.7-9.3M6.7 7v3.8M9.3 7v3.8"/>"#
            }
            Self::Stop => {
                r#"<rect x="4" y="4" width="8" height="8" rx="1.2" fill="black" stroke="none"/>"#
            }
        }
    }

    pub fn draw(self, size: f32, color: Hsla) -> Svg {
        let shapes = self.shapes();
        let data = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16" fill="none" stroke="black" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round">{shapes}</svg>"#
        );
        svg()
            .data(data.as_bytes())
            .flex_none()
            .size(px(size))
            .text_color(color)
    }
}
