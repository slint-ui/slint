// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

mod common;

use i_slint_core::input::{InternalKeyEvent, KeyEventType};
use slint::platform::software_renderer::{
    MinimalSoftwareWindow, PremultipliedRgbaColor, SoftwareRenderer, TargetPixel,
};
use std::rc::Rc;

#[allow(dead_code)]
#[derive(Clone, Copy, Default)]
struct TestPixel(bool);

impl TargetPixel for TestPixel {
    fn blend(&mut self, _color: PremultipliedRgbaColor) {
        *self = Self(true);
    }

    fn from_rgb(_red: u8, _green: u8, _blue: u8) -> Self {
        Self(true)
    }
}

const WIDTH: usize = 200;
const HEIGHT: usize = 100;

fn setup() -> Rc<MinimalSoftwareWindow> {
    common::setup(WIDTH as u32, HEIGHT as u32)
}

fn render_and_get_miss_count(renderer: &SoftwareRenderer) -> u64 {
    renderer.text_layout_cache().reset_cache_miss_count();
    let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
    renderer.render(buf.as_mut_slice(), WIDTH);
    renderer.text_layout_cache().cache_miss_count()
}

/// Renders into real pixels and counts the reddish ones. The tests below paint everything else
/// white, so a red count is "did this run of glyphs get the color it was supposed to get".
fn render_and_count_red(window: &Rc<MinimalSoftwareWindow>) -> usize {
    let mut buf = vec![slint::Rgb8Pixel::default(); WIDTH * HEIGHT];
    window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH);
    });
    buf.iter().filter(|p| p.r > 120 && p.g < 120 && p.b < 120).count()
}

#[test]
fn cache_hit_avoids_reshaping() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            Text {
                text: "Hello World";
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut miss_count = 0u64;

    // First render: should shape at least once
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected at least one cache miss on first render");

    // Second render without changes: should hit cache
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Expected zero cache misses on re-render without changes");
}

#[test]
fn font_registration_reshapes_cached_text() {
    let _window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> fresh-text;
            out property <length> cached-width: cached.preferred-width;
            out property <length> fresh-width: fresh.preferred-width;
            cached := Text {
                font-family: "Inter";
                font-size: 40px;
                text: "Hello World";
            }
            fresh := Text {
                font-family: "Inter";
                font-size: 40px;
                text: fresh-text;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    let fallback_width = ui.get_cached_width();

    static FONT: &[u8] =
        include_bytes!("../../../../internal/common/sharedfontique/Inter-VariableFont.ttf");
    let ctx = i_slint_core::window::WindowInner::from_pub(ui.window()).context();
    ctx.font_context().borrow_mut().register_static_font(FONT);
    ctx.mark_fonts_dirty();

    ui.set_fresh_text("Hello World".into());
    assert_ne!(ui.get_fresh_width(), fallback_width, "the registered font should be used");
    assert_eq!(ui.get_cached_width(), ui.get_fresh_width());
}

#[test]
fn text_change_invalidates_cache() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> label: "Hello";
            Text {
                text: label;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change text
    ui.set_label("Goodbye".into());

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected cache miss after text change");
}

#[test]
fn text_change_repaints_after_eviction() {
    let window = setup();

    // A fixed geometry, because a size that follows the text would repaint it regardless.
    slint::slint! {
        #[edition = "1.20"]
        export component EvictionComponent inherits Window {
            in property <string> busy: "0";
            in property <string> quiet: "Hello";
            Text { y: 0px; width: 200px; height: 40px; text: busy; }
            Text { y: 50px; width: 200px; height: 40px; text: quiet; }
        }
    }

    let ui = EvictionComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Every change reshapes, so this crosses the sweep threshold while `quiet` isn't redrawn.
    for i in 1..=2048 {
        ui.set_busy(i.to_string().into());
        window.draw_if_needed(|renderer| {
            render_and_get_miss_count(renderer);
        });
    }

    ui.set_quiet("Goodbye".into());
    let mut miss_count = 0u64;
    assert!(
        window.draw_if_needed(|renderer| {
            miss_count = render_and_get_miss_count(renderer);
        }),
        "changing the evicted text must request a redraw"
    );
    assert!(miss_count > 0, "the evicted text must be reshaped");
}

#[test]
fn font_size_change_invalidates_cache() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <length> size: 16px;
            Text {
                text: "Hello";
                font-size: size;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change font-size
    ui.set_size(24.0);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected cache miss after font-size change");
}

#[test]
fn font_weight_change_invalidates_cache() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <int> weight: 400;
            Text {
                text: "Hello";
                font-weight: weight;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change font-weight
    ui.set_weight(700);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected cache miss after font-weight change");
}

#[test]
fn wrap_change_invalidates_cache() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <bool> use-no-wrap: false;
            Text {
                text: "Hello World this is a long text";
                wrap: use-no-wrap ? no-wrap : word-wrap;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render (word-wrap)
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change wrap to no-wrap
    ui.set_use_no_wrap(true);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected cache miss after wrap change");
}

#[test]
fn line_height_factor_change_invalidates_cache() {
    let window = setup();

    // A fixed size, so the redraw can't come from a layout change.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <float> factor: 1;
            Text {
                width: 100px;
                height: 50px;
                text: "Hello\nWorld";
                line-height-factor: factor;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    ui.set_factor(2.0);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected cache miss after line-height-factor change");
}

#[test]
fn width_dependent_line_height() {
    let window = setup();

    // #13799. The window is 200px wide, so the factor is 2.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> content: "Hello\nWorld";
            out property <length> spaced-height: spaced.preferred-height;
            out property <length> natural-height: natural.preferred-height;
            HorizontalLayout {
                spaced := Text { text: root.content; line-height-factor: self.width / 100px; }
            }
            natural := Text { text: "Hello\nWorld"; }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });
    assert!((ui.get_spaced_height() - 2.0 * ui.get_natural_height()).abs() < 1.0);

    ui.set_content("Hello\nOther World".into());

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 1, "The width measurement should reuse the factor it was shaped with");
    assert!((ui.get_spaced_height() - 2.0 * ui.get_natural_height()).abs() < 1.0);
}

#[test]
fn width_dependent_line_height_with_word_wrap_shapes_once() {
    let window = setup();

    // A `word-wrap` Text measures its width through the content widths cache instead.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> content: "Hello\nWorld";
            HorizontalLayout {
                Text {
                    text: root.content;
                    wrap: word-wrap;
                    line-height-factor: self.width / 100px;
                }
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    ui.set_content("Hello\nOther World".into());

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 1, "Expected measuring the height and drawing to share one shaping");
}

#[test]
fn wrapping_items_shape_once_per_layout_pass() {
    let window = setup();

    // A `word-wrap` Text wouldn't show this: its width comes from the content widths cache.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> content: "Hello World this is a long text";
            HorizontalLayout {
                TextInput { text: root.content; wrap: word-wrap; }
                Text { text: root.content; wrap: char-wrap; }
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // New text invalidates both entries, so this counts one pass' worth of shaping.
    ui.set_content("Hello World this is another long text".into());

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 2, "Expected each of the two items to be shaped once");
}

#[test]
fn alignment_change_does_not_reshape() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <bool> use-center-align: false;
            Text {
                text: "Hello World";
                horizontal-alignment: use-center-align ? TextHorizontalAlignment.center : TextHorizontalAlignment.left;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render (left-aligned)
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change alignment to center
    ui.set_use_center_align(true);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Alignment change should not cause reshaping");
}

#[test]
fn overflow_change_does_not_reshape() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <bool> use-elide: false;
            Text {
                text: "Hello World";
                overflow: use-elide ? TextOverflow.elide : TextOverflow.clip;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render (clip)
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change overflow to elide
    ui.set_use_elide(true);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Overflow change should not cause reshaping");
}

#[test]
fn width_measurement_reuses_layout_with_line_height_factor() {
    let window = setup();

    // The overflow change re-measures the width, which mustn't evict the entry shaped with the
    // factor.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <bool> use-elide: false;
            HorizontalLayout {
                Text {
                    text: "Hello World";
                    line-height-factor: 1.5;
                    overflow: use-elide ? TextOverflow.elide : TextOverflow.clip;
                }
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    ui.set_use_elide(true);

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Measuring the width should reuse the layout shaped with the factor");
}

#[test]
fn color_change_does_not_reshape() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <color> text-color: black;
            Text {
                text: "Hello World";
                color: text-color;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // First render
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });

    // Change color
    ui.set_text_color(slint::Color::from_rgb_u8(255, 0, 0));

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Color change should not cause reshaping");
}

#[test]
fn scale_factor_change_invalidates_cache() {
    let window = setup();

    // Shaped glyph advances are in physical pixels, so an entry is only good for the scale factor
    // it was shaped at. The renderers drop the cache when they notice a new scale factor, but that
    // happens when rendering starts -- and the layout pass that follows the change measures first.
    slint::slint! {
        #[edition = "1.20"]
        export component ScaleComponent inherits Window {
            out property <length> preferred: label.preferred-width;
            HorizontalLayout {
                alignment: start;
                label := Text {
                    text: "Hello World";
                }
            }
        }
    }

    let ui = ScaleComponent::new().unwrap();
    ui.show().unwrap();

    // Render once at 1x so that the cache holds paragraphs shaped for that scale factor.
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });
    let at_one = ui.get_preferred();
    assert!(at_one > 0.);

    // Measure at the new scale factor before rendering again, the way a real layout pass does.
    ui.window()
        .dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: 2.0 });
    let at_two = ui.get_preferred();

    assert!(
        (at_two - at_one).abs() <= at_one * 0.05,
        "the logical width must not follow the scale factor ({at_one} at 1x, {at_two} at 2x)"
    );
}

#[test]
fn link_color_survives_measuring() {
    let window = setup();

    // The link color is baked into the shaped glyph brushes, so measuring and drawing have to
    // shape it identically -- otherwise whichever runs first wins and the other one's color is
    // silently dropped. Layout runs first, so a mismatch shows up as unstyled link text.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            background: white;
            StyledText {
                text: @markdown("[hello](http://example.com)");
                default-color: white;
                link-color: #ff0000;
                default-font-size: 30px;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    assert!(render_and_count_red(&window) > 0, "link color was lost");
}

#[test]
fn text_input_cache_hit_avoids_reshaping() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> label: "Hello World";
            TextInput {
                text: label;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));

    // The first render may well find the text already shaped by the layout pass that preceded it,
    // so provoke a reshape rather than assuming one, and only then check that a redraw reuses it.
    ui.set_label("Goodbye World".into());
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected a cache miss after the text changed");

    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Expected zero cache misses on re-render without changes");
}

#[test]
fn password_input_is_cached() {
    let window = setup();

    // A password field shapes a substituted text, but the substitution is the same on every path,
    // so the result is a pure function of its properties like any other text.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> secret: "hunter2";
            TextInput {
                text: secret;
                input-type: password;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));

    ui.set_secret("correct horse".into());
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected a cache miss after the text changed");

    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert_eq!(miss_count, 0, "Expected zero cache misses on re-render without changes");
}

#[test]
fn composition_is_shaped_through_the_cache() {
    let window = setup();

    // An IME composition is part of the displayed text, so every path shapes it like any other
    // text and shares one cache entry -- drawing included, now that the composition's decoration
    // is applied by clipping at draw time instead of being baked into the glyph brushes.
    //
    // The input is sized by hand, so no layout pass measures it once the composition starts: the
    // cursor rect query is then the only thing that shapes the composed text, and the cache miss
    // it accounts for is what tells the two apart.
    slint::slint! {
        #[edition = "1.20"]
        export component CursorComponent inherits Window {
            forward-focus: input;
            out property <length> cursor-x;
            out property <length> text-width: input.preferred-width;
            input := TextInput {
                x: 0; y: 0; width: 180px; height: 40px;
                text: "ab";
                wrap: no-wrap;
                cursor-position-changed(position) => { root.cursor-x = position.x; }
            }
        }
    }

    let ui = CursorComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));

    // Render once so everything is shaped and settled, then start counting from zero.
    let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH);
        renderer.text_layout_cache().reset_cache_miss_count();
    }));
    // Where the text ends without a composition, i.e. the width of "ab".
    let without_composition = ui.get_text_width();

    // Updating the composition moves the cursor, and the cursor rect is the first thing to shape
    // the composed text.
    let mut event = InternalKeyEvent::default();
    event.event_type = KeyEventType::UpdateComposition;
    event.preedit_text = "WWWWWWWWWW".into();
    // Where the IME puts the cursor: at the end of the composition.
    event.cursor_position = Some(2 + "WWWWWWWWWW".len() as i32);
    ui.window().dispatch_event(slint::platform::WindowEvent::internal(event));

    // Read the counter before rendering, so it only covers the cursor rect query above, and again
    // afterwards to see what drawing the composition adds.
    let (mut after_cursor_rect, mut after_render) = (0u64, 0u64);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        after_cursor_rect = renderer.text_layout_cache().cache_miss_count();
        renderer.render(buf.as_mut_slice(), WIDTH);
        after_render = renderer.text_layout_cache().cache_miss_count();
    }));

    // One miss, not none: the cursor rect went through the cache rather than shaping beside it.
    assert_eq!(
        after_cursor_rect, 1,
        "the cursor rect should shape the composition through the cache"
    );
    // Drawing is served by that same entry, so it neither adds a miss nor costs the next query
    // its hit.
    assert_eq!(after_render, 1, "drawing the composition should reuse the cache entry");

    assert!(
        ui.get_cursor_x() > without_composition,
        "the cursor should sit past the composition ({} with, text ends at {without_composition})",
        ui.get_cursor_x()
    );
}

#[test]
fn text_input_selection_still_colors_text() {
    let window = setup();

    // The selection foreground is applied when drawing, by clipping the runs the selection covers,
    // so the selected text is served from the very same cache entry as the unselected text and has
    // to come out red all the same.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            background: white;
            public function select() { input.select-all(); }
            input := TextInput {
                text: "Hello";
                color: white;
                selection-background-color: white;
                selection-foreground-color: #ff0000;
                font-size: 30px;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    // Render once unselected, which populates the cache entry, and only then select.
    assert_eq!(render_and_count_red(&window), 0, "nothing should be red before selecting");

    ui.invoke_select();
    window.request_redraw();
    assert!(render_and_count_red(&window) > 0, "selection foreground color was lost");
}

#[test]
fn text_input_selection_change_does_not_reshape() {
    let window = setup();

    // Selecting is not a shaping input: the shaped glyphs are identical with and without a
    // selection, which is what keeps a drag-select from re-shaping the whole document on every
    // mouse move. Moving the cursor is the same story.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> content: "Hello World";
            callback select(start: int, end: int);
            input := TextInput {
                text: content;
            }
            select(start, end) => {
                input.set-selection-offsets(start, end);
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut miss_count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));

    // As in `text_input_cache_hit_avoids_reshaping`, the first render may find the text already
    // shaped by the layout pass before it, so provoke a miss rather than assuming one. It also
    // shows this input's draw is on the cache at all, and can therefore miss it.
    //
    // What the zero-miss assertions below catch is a selection becoming a shaping input again:
    // baking the selection colors into the glyphs makes the selection properties dependencies of
    // the entry, and each change then invalidates it. They cannot catch shaping that deliberately
    // side-steps the cache, since that records no miss to count.
    ui.set_content("Hello World!".into());
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        miss_count = render_and_get_miss_count(renderer);
    }));
    assert!(miss_count > 0, "Expected a cache miss after the text changed");

    for (start, end, what) in
        [(0, 5, "selecting"), (0, 8, "extending the selection"), (3, 8, "moving the selection")]
    {
        ui.invoke_select(start, end);
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            miss_count = render_and_get_miss_count(renderer);
        }));
        assert_eq!(miss_count, 0, "{what} should not cause reshaping");
    }
}

#[test]
fn ime_composition_is_not_served_a_stale_size() {
    let window = setup();

    // Measuring and drawing share one cache entry, and the entry is invalidated by whatever the
    // path that filled it happened to read. Both must therefore shape through the same accessor:
    // if drawing filled the entry without looking at the composition, a later measurement would
    // trust that entry and size the box for the pre-composition text.
    slint::slint! {
        #[edition = "1.20"]
        export component ImeComponent inherits Window {
            forward-focus: input;
            out property <length> preferred: input.preferred-width;
            HorizontalLayout {
                alignment: start;
                input := TextInput {
                    text: "ab";
                    wrap: no-wrap;
                }
            }
        }
    }

    let ui = ImeComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));

    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });
    let before = ui.get_preferred();

    let mut event = InternalKeyEvent::default();
    event.event_type = KeyEventType::UpdateComposition;
    event.preedit_text = "WWWWWWWWWW".into();
    ui.window().dispatch_event(slint::platform::WindowEvent::internal(event));

    window.request_redraw();
    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });
    assert!(
        ui.get_preferred() > before,
        "the box should grow to fit the composition ({before} before, {} during)",
        ui.get_preferred()
    );
}

fn render_and_get_layout_miss_count(renderer: &SoftwareRenderer) -> u64 {
    renderer.text_layout_cache().reset_layout_miss_count();
    let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
    renderer.render(buf.as_mut_slice(), WIDTH);
    renderer.text_layout_cache().layout_miss_count()
}

#[test]
fn unchanged_layout_inputs_reuse_the_line_breaking() {
    let window = setup();

    // Line breaking is retained in the cache entry alongside the shaped paragraphs: a draw whose
    // breaking inputs (width, horizontal alignment, max-lines, overflow) match the retained state
    // reuses it wholesale. Anything else -- moving the item, vertical alignment -- must not break
    // lines again.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <length> item-x: 0px;
            in property <length> w: 180px;
            in property <bool> align-right: false;
            in property <bool> align-bottom: false;
            in property <string> content: "Hello World this text wraps across several lines";
            TextInput {
                x: item-x; y: 0; width: w; height: 80px;
                horizontal-alignment: align-right ? TextHorizontalAlignment.right : TextHorizontalAlignment.left;
                vertical-alignment: align-bottom ? TextVerticalAlignment.bottom : TextVerticalAlignment.top;
                text: content;
                wrap: word-wrap;
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut count = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));

    // Moving the item redraws it at the same width: the retained breaking must be reused.
    ui.set_item_x(5.0);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));
    assert_eq!(count, 0, "moving the item must not break its lines again");

    // The width is a breaking input.
    ui.set_w(120.0);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));
    assert!(count > 0, "a width change must break lines again");

    // So is the horizontal alignment (parley bakes it into the line layout).
    ui.set_align_right(true);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));
    assert!(count > 0, "an alignment change must break lines again");

    // Vertical alignment only moves the finished block; deliberately not a breaking input.
    ui.set_align_bottom(true);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));
    assert_eq!(count, 0, "vertical alignment must not break lines again");

    // A text change reshapes, which discards the retained breaking with the entry.
    ui.set_content("Different text that also wraps across several lines".into());
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        count = render_and_get_layout_miss_count(renderer);
    }));
    assert!(count > 0, "a text change must break lines again");
}

#[test]
fn measuring_and_drawing_share_the_breaking_of_text_that_does_not_wrap() {
    let window = setup();

    // Reading `preferred-height` measures the text without a width, and drawing passes the
    // item's width. Text that doesn't wrap, aligned left and clipped, breaks into the same lines
    // at both widths.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in property <string> content: "Hello World";
            label := Text { x: 0; y: 0; text: content; }
            Rectangle { y: label.preferred-height; height: 1px; background: black; }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
    while window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH);
        reset_counts(renderer);
    }) {}

    ui.set_content("Different text".into());
    let (mut shaping, mut breaking) = (0u64, 0u64);
    assert!(window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH);
        (shaping, breaking) = counts(renderer);
    }));
    assert_eq!(shaping, 1, "a text change must reshape once");
    assert_eq!(breaking, 1, "measuring and drawing must share one line breaking");
}

#[test]
fn sweeps_of_a_frame_that_shapes_many_texts_stay_proportional_to_them() {
    let window = setup();

    // Every text is in use, so no sweep can drop any of them. Each sweep visits all entries, so
    // sweeping after a fixed number of new ones would visit about TEXTS² / 1024 entries.
    const TEXTS: usize = 10_000;
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            for i in 10000: Text { text: "x"; }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    let mut visited = 0u64;
    assert!(window.draw_if_needed(|renderer| {
        let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
        renderer.render(buf.as_mut_slice(), WIDTH);
        visited = renderer.text_layout_cache().swept_entry_count();
    }));
    assert!(
        visited <= 4 * TEXTS as u64,
        "the sweeps visited {visited} entries while {TEXTS} texts were shaped"
    );
}

fn reset_counts(renderer: &SoftwareRenderer) {
    renderer.text_layout_cache().reset_cache_miss_count();
    renderer.text_layout_cache().reset_layout_miss_count();
}

fn counts(renderer: &SoftwareRenderer) -> (u64, u64) {
    (
        renderer.text_layout_cache().cache_miss_count(),
        renderer.text_layout_cache().layout_miss_count(),
    )
}

#[test]
fn cursor_movement_reuses_the_cached_layout() {
    let window = setup();

    // Moving the cursor by line or by page asks the renderer two questions about the same text:
    // where the cursor is now, and which byte offset sits at the point it should move to. Neither
    // is a shaping input nor a line breaking input, so both have to come out of the entry the
    // previous draw left behind, without reshaping and without breaking lines again.
    //
    // This used to cost two or three line breaking passes per keystroke, because the entry only
    // retained the shaped glyphs. It stopped costing anything once the entry started retaining
    // the line breaking too, and this test is what keeps it that way.
    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            in-out property <string> content: "Hello World this text wraps across several lines and keeps going for a while";
            out property <int> offset: input.cursor-position-byte-offset;
            input := TextInput {
                x: 0; y: 0; width: 180px; height: 90px;
                // Without this, PageUp and PageDown return before they ever reach the layout.
                page-height: 40px;
                text <=> root.content;
                wrap: word-wrap;
                single-line: false;
            }
            init => { input.focus(); }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();
    ui.window().dispatch_event(slint::platform::WindowEvent::WindowActiveChanged(true));

    // Draw until nothing is dirty, so the measurements below start from a fully cached state.
    let mut buf = vec![TestPixel(false); WIDTH * HEIGHT];
    while window.draw_if_needed(|renderer| {
        renderer.render(buf.as_mut_slice(), WIDTH);
    }) {}

    // As in `text_input_selection_change_does_not_reshape`, provoke a miss rather than assuming
    // one. The zeroes below only mean something if the counters can move at all, and a text
    // change is the one thing that has to move both of them.
    ui.set_content("A different string that also wraps over more than one line".into());
    let (mut shaping, mut breaking) = (0u64, 0u64);
    window.request_redraw();
    assert!(window.draw_if_needed(|renderer| {
        reset_counts(renderer);
        renderer.render(buf.as_mut_slice(), WIDTH);
        (shaping, breaking) = counts(renderer);
        // Leaves the counters at zero for the first pass through the loop below.
        reset_counts(renderer);
    }));
    assert!(
        shaping > 0 && breaking > 0,
        "a text change must reshape and break lines, or the counters aren't wired up \
         and every assertion below passes for the wrong reason"
    );

    // Home and End are left out: they only map to StartOfLine and EndOfLine off Apple platforms.
    // Both run the same two queries as the four below, differing only in the point they probe.
    for (key, what) in [
        (slint::platform::Key::DownArrow, "moving to the next line"),
        (slint::platform::Key::UpArrow, "moving to the previous line"),
        (slint::platform::Key::PageDown, "moving a page down"),
        (slint::platform::Key::PageUp, "moving a page up"),
    ] {
        let before = ui.get_offset();
        ui.window().dispatch_event(slint::platform::WindowEvent::KeyPressed { text: key.into() });

        // Read before rendering, so the draw can't add misses to what the key press cost. The
        // render and reset that follow settle the counters for the next pass.
        let (mut shaping, mut breaking) = (0u64, 0u64);
        window.request_redraw();
        assert!(window.draw_if_needed(|renderer| {
            (shaping, breaking) = counts(renderer);
            renderer.render(buf.as_mut_slice(), WIDTH);
            reset_counts(renderer);
        }));
        assert_eq!(shaping, 0, "{what} should not reshape");
        assert_eq!(breaking, 0, "{what} should not break lines again");

        // Without this the test would still pass if the key stopped moving the cursor at all,
        // since doing nothing also reshapes nothing.
        assert_ne!(before, ui.get_offset(), "{what} should have moved the cursor");
    }
}

/// Fonts and fallbacks registered through `shared_collection()` must reach text that was
/// already shaped, for example a CJK font that's downloaded after the UI is shown.
#[cfg(feature = "unstable-fontique-013")]
#[test]
fn shared_collection_change_invalidates_cache() {
    let window = setup();

    slint::slint! {
        #[edition = "1.20"]
        export component TestComponent inherits Window {
            Text {
                text: "Hello World";
            }
        }
    }

    let ui = TestComponent::new().unwrap();
    ui.show().unwrap();

    window.draw_if_needed(|renderer| {
        render_and_get_miss_count(renderer);
    });
    assert!(!window.draw_if_needed(|_| {}), "Nothing changed, so nothing should be redrawn");

    drop(slint::fontique_013::shared_collection());

    let mut miss_count = 0u64;
    assert!(
        window.draw_if_needed(|renderer| {
            miss_count = render_and_get_miss_count(renderer);
        }),
        "Changing the font collection should request a redraw"
    );
    assert!(miss_count > 0, "Expected cache miss after the font collection changed");
}
