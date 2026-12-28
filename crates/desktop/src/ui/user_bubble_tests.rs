use super::*;

#[test]
fn portal_bubble_has_a_theme_aware_outline_and_distinct_fill() {
    let palettes = [
        Palette {
            background: Color::from_rgb8(250, 250, 250),
            sidebar: Color::from_rgb8(244, 244, 244),
            foreground: Color::from_rgb8(30, 30, 30),
            secondary: Color::from_rgb8(238, 238, 238),
            muted: Color::from_rgb8(110, 110, 110),
            accent: Color::from_rgb8(50, 100, 200),
            border: Color::from_rgb8(205, 205, 205),
            card: Color::WHITE,
        },
        Palette {
            background: Color::from_rgb8(13, 17, 23),
            sidebar: Color::from_rgb8(20, 24, 30),
            foreground: Color::from_rgb8(230, 237, 243),
            secondary: Color::from_rgb8(28, 32, 38),
            muted: Color::from_rgb8(135, 145, 155),
            accent: Color::from_rgb8(80, 145, 255),
            border: Color::from_rgb8(95, 105, 120),
            card: Color::from_rgb8(24, 28, 34),
        },
    ];

    for p in palettes {
        let style = portal_user_bubble_style(p);
        assert_eq!(style.background, Some(Background::Color(p.ink(0.10))));
        assert_eq!(style.border.color, Color { a: 0.5, ..p.border });
        assert_eq!(style.border.width, 1.0);
        assert_eq!(style.border.radius, 12.0.into());
    }
}
