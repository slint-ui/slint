// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `i_slint_core::planes` on the item trees the compiler produces.

#![cfg(feature = "internal")]

use std::pin::Pin;

use i_slint_backend_testing::ElementRoot;
use i_slint_compiler::project_file::{Overrides, ProjectFileData};
use i_slint_core::Color;
use i_slint_core::item_rendering::{
    CachedRenderingData, ItemRenderer, ItemRendererFeatures, RenderBorderRectangle, RenderImage,
    RenderRectangle, RenderText, render_component_items,
};
use i_slint_core::item_tree::{ItemRc, ItemTreeRc};
use i_slint_core::items::{BoxShadow, Layer, Path, RenderingResult, TextInput};
use i_slint_core::lengths::{
    ItemTransform, LogicalBorderRadius, LogicalPoint, LogicalRect, LogicalSize, LogicalVector,
    ScaleFactor,
};
use i_slint_core::partial_renderer::{PartialRenderingState, SplitSide, WindowSplit};
use i_slint_core::planes::{PlaneCandidate, PlaneChooser, plane_candidates, remove_covered};
use i_slint_core::window::WindowInner;
use slint_interpreter::{Compiler, ComponentHandle, ComponentInstance, Value};

fn compile(code: &str) -> ComponentInstance {
    i_slint_backend_testing::init_no_event_loop();
    let mut compiler = Compiler::default();
    compiler.set_overrides(
        Overrides {
            project: ProjectFileData {
                experimental_features: Some(
                    i_slint_compiler::ExperimentalFeature::DisplayPlanes.into(),
                ),
                ..Default::default()
            },
            ..Default::default()
        },
        i_slint_core::InternalToken,
    );
    let result =
        i_slint_compiler::poll_ready(compiler.build_from_source(code.into(), Default::default()));
    assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
    let instance = result.component("TestCase").unwrap().create().unwrap();
    instance.window().set_size(i_slint_core::api::LogicalSize::new(400., 300.));
    instance
}

fn candidates(instance: &ComponentInstance) -> Vec<PlaneCandidate> {
    let item_tree = ItemTreeRc::downgrade(&instance.item_tree());
    plane_candidates(
        WindowInner::from_pub(instance.window()),
        &[(item_tree, LogicalPoint::default())],
    )
}

/// The candidates' rectangles as `(x, y, width, height)`, rounded,
/// and which later candidates cover them.
fn summary(candidates: &[PlaneCandidate]) -> Vec<((f32, f32, f32, f32), Vec<usize>)> {
    candidates
        .iter()
        .map(|candidate| (rounded(candidate.rect), candidate.covered_by.clone()))
        .collect()
}

fn rounded(rect: LogicalRect) -> (f32, f32, f32, f32) {
    let rect = rect.round();
    (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height)
}

fn covered(candidates: &[PlaneCandidate]) -> Vec<bool> {
    candidates.iter().map(|candidate| candidate.covered).collect()
}

#[test]
fn hinted_layers_are_candidates_in_paint_order() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle { x: 0; y: 0; background: blue; }
            Rectangle {
                x: 20px;
                y: 10px;
                width: 200px;
                height: 100px;
                Rectangle {
                    x: 5px;
                    y: 0;
                    width: 100px;
                    height: 50px;
                    animates-position: true;
                    background: red;
                    Text { x: 0; y: 0; text: "Door"; }
                }
            }
            Rectangle { x: 120px; y: 0; width: 100px; height: 50px; animates-position: true; background: green; }
            Rectangle { x: 300px; y: 0; width: 10px; height: 10px; animates-position: false; background: green; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [((25., 10., 100., 50.), vec![1]), ((120., 0., 100., 50.), vec![])]
    );
    let origins: Vec<_> = candidates.iter().map(|candidate| candidate.origin).collect();
    assert_eq!(origins, [LogicalPoint::new(25., 10.), LogicalPoint::new(120., 0.)]);
}

#[test]
fn later_content_that_overlaps_covers() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle { x: 0; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle { x: 200px; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Text { x: 50px; y: 50px; text: "Over the first"; }
            // Touches the second, but doesn't overlap it.
            Rectangle { x: 100px; y: 0; width: 100px; height: 100px; background: blue; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [((0., 0., 100., 100.), vec![]), ((200., 0., 100., 100.), vec![])]
    );
    assert_eq!(covered(&candidates), [true, false]);
}

#[test]
fn content_that_draws_nothing_does_not_cover() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle { x: 0; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle {
                x: 0;
                y: 0;
                TouchArea { }
                Rectangle { border-width: 2px; }
                Rectangle { opacity: 0; background: blue; }
                Rectangle { visible: false; background: blue; }
            }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(summary(&candidates), [((0., 0., 100., 100.), vec![])]);
    assert_eq!(covered(&candidates), [false]);
}

#[test]
fn content_at_a_nan_position_is_no_candidate_and_does_not_cover() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in property <float> zero: 0;
            Rectangle { x: 0; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle {
                x: 1px * zero / zero;
                y: 0;
                width: 100px;
                height: 100px;
                animates-position: true;
                background: blue;
            }
            Rectangle { x: 1px * zero / zero; y: 0; width: 100px; height: 100px; background: blue; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(summary(&candidates), [((0., 0., 100., 100.), vec![])]);
    assert_eq!(covered(&candidates), [false]);
}

#[test]
fn layers_under_transforms_opacity_or_blurs_are_not_candidates() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle {
                x: 0;
                y: 0;
                width: 50px;
                height: 50px;
                transform-rotation: 10deg;
                Rectangle { animates-position: true; background: red; }
            }
            Rectangle {
                x: 60px;
                y: 0;
                width: 50px;
                height: 50px;
                opacity: 0.5;
                Rectangle { animates-position: true; background: red; }
            }
            // The layer holds its own transform, so a plane can still show it.
            Rectangle {
                x: 240px;
                y: 0;
                width: 50px;
                height: 50px;
                animates-position: true;
                background: red;
                transform-rotation: 90deg;
            }
            // The blur reaches 30px beyond the rectangle.
            Rectangle {
                x: 340px;
                y: 0;
                width: 50px;
                height: 50px;
                animates-position: true;
                background: #fff4;
                backdrop-blur: 10px;
            }
        }
        "#,
    );
    assert_eq!(summary(&candidates(&instance)), [((240., 0., 50., 50.), vec![])]);
}

#[test]
fn the_opacity_of_the_hinted_element_goes_with_its_candidate() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle {
                x: 0;
                y: 0;
                width: 50px;
                height: 50px;
                animates-position: true;
                opacity: 0.5;
                background: red;
            }
            Rectangle { x: 60px; y: 0; width: 50px; height: 50px; animates-position: true; background: red; }
            Rectangle {
                x: 120px;
                y: 0;
                width: 50px;
                height: 50px;
                animates-position: true;
                opacity: 0;
                background: red;
            }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(summary(&candidates), [((0., 0., 50., 50.), vec![]), ((60., 0., 50., 50.), vec![])]);
    let opacities: Vec<_> = candidates.iter().map(|candidate| candidate.opacity).collect();
    assert_eq!(opacities, [0.5, 1.]);
}

#[test]
fn clipped_layers_are_candidates_unless_rounded_corners_cut_them() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle {
                x: 0;
                y: 0;
                width: 100px;
                height: 100px;
                clip: true;
                Rectangle { x: 50px; y: 0; width: 100px; height: 50px; animates-position: true; background: red; }
                Rectangle { x: 0; y: 60px; width: 50px; height: 30px; animates-position: true; background: red; }
            }
            // Over the part of the first layer that the clip cuts off.
            Rectangle { x: 120px; y: 0; width: 50px; height: 40px; background: blue; }
            Rectangle {
                x: 200px;
                y: 0;
                width: 100px;
                height: 100px;
                border-radius: 20px;
                clip: true;
                // In the rounded corner
                Rectangle { x: 0; y: 0; width: 50px; height: 50px; animates-position: true; background: red; }
                Rectangle { x: 20px; y: 20px; width: 60px; height: 60px; animates-position: true; background: red; }
            }
            // The window only crops a layer, as a display plane does.
            Rectangle { x: 350px; y: 0; width: 100px; height: 50px; animates-position: true; background: red; }
            // Off-screen, so it shows nothing.
            Rectangle { x: 400px; y: 100px; width: 50px; height: 50px; animates-position: true; background: red; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [
            ((50., 0., 100., 50.), vec![]),
            ((0., 60., 50., 30.), vec![]),
            ((220., 20., 60., 60.), vec![]),
            ((350., 0., 100., 50.), vec![])
        ]
    );
    let clips: Vec<_> = candidates
        .iter()
        .map(|candidate| {
            let clip = candidate.clip.round();
            (clip.origin.x, clip.origin.y, clip.size.width, clip.size.height)
        })
        .collect();
    assert_eq!(
        clips,
        [(0., 0., 100., 100.), (0., 0., 100., 100.), (200., 0., 100., 100.), (0., 0., 400., 300.)]
    );
}

#[test]
fn a_layer_that_is_not_a_candidate_covers_the_ones_below() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle { x: 0; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle { x: 50px; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle {
                x: 120px;
                y: 0;
                width: 100px;
                height: 100px;
                opacity: 0.5;
                Rectangle { animates-position: true; background: red; }
            }
            Rectangle { x: 300px; y: 0; width: 50px; height: 50px; animates-position: true; background: red; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [
            ((0., 0., 100., 100.), vec![1]),
            ((50., 0., 100., 100.), vec![]),
            ((300., 0., 50., 50.), vec![])
        ]
    );
    assert_eq!(covered(&candidates), [true, true, false]);
    let painted_after: Vec<_> =
        candidates.iter().map(|candidate| rounded(candidate.painted_after)).collect();
    assert_eq!(painted_after, [(50., 0., 300., 100.), (120., 0., 230., 100.), (0., 0., 0., 0.)]);
}

#[test]
fn cached_layers_are_candidates_too() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            Rectangle {
                x: 0;
                y: 0;
                width: 50px;
                height: 50px;
                cache-rendering-hint: true;
                Rectangle { animates-position: true; background: red; }
            }
            Rectangle {
                x: 60px;
                y: 0;
                width: 50px;
                height: 50px;
                cache-rendering-hint: true;
                opacity: 0.5;
                background: red;
            }
            Rectangle {
                x: 120px;
                y: 0;
                width: 50px;
                height: 50px;
                transform-rotation: 10deg;
                Rectangle { cache-rendering-hint: true; background: red; }
            }
            Rectangle { x: 180px; y: 0; width: 50px; height: 50px; animates-position: true; background: red; }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [
            ((0., 0., 50., 50.), vec![]),
            ((60., 0., 50., 50.), vec![]),
            ((180., 0., 50., 50.), vec![])
        ]
    );
    let hints: Vec<_> = candidates
        .iter()
        .map(|candidate| (candidate.cache_rendering_hint, candidate.opacity))
        .collect();
    assert_eq!(hints, [(true, 1.), (true, 0.5), (false, 1.)]);
}

#[test]
fn cached_layers_get_planes_while_they_move() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in property <length> panel-x;
            Rectangle { x: root.panel-x; y: 0; width: 100px; height: 100px; cache-rendering-hint: true; background: red; }
            Rectangle { x: 200px; y: 0; width: 100px; height: 100px; cache-rendering-hint: true; background: red; }
        }
        "#,
    );
    let candidates = || candidates(&instance);
    assert_eq!(
        summary(&candidates()),
        [((0., 0., 100., 100.), vec![]), ((200., 0., 100., 100.), vec![])]
    );

    let mut chooser = PlaneChooser::default();
    let mut frame = || chooser.choose(&candidates(), 4, false, 0., |_| true).layers;
    assert_eq!(frame(), [] as [usize; 0]);
    instance.set_property("panel-x", Value::Number(10.)).unwrap();
    assert_eq!(frame(), [0]);
    assert_eq!(frame(), [0]);
    assert_eq!(frame(), [] as [usize; 0]);
}

#[test]
fn layers_whose_position_animates_get_planes_while_they_move() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in-out property <float> progress;
            animate progress { duration: 1s; }
            Rectangle { x: root.progress * 100px; y: 0; width: 50px; height: 50px; background: red; }
            Rectangle {
                x: 200px;
                y: 100px;
                width: 50px;
                height: 50px;
                background: blue;
                animate x { duration: 1s; }
            }
            Rectangle { x: 300px; y: 0; width: 50px; height: 50px; background: green; }
        }
        "#,
    );
    let candidates = || candidates(&instance);
    assert_eq!(
        summary(&candidates()),
        [((0., 0., 50., 50.), vec![]), ((200., 100., 50., 50.), vec![])]
    );

    let mut chooser = PlaneChooser::default();
    let mut frame = || chooser.choose(&candidates(), 4, false, 0., |_| true).layers;
    assert_eq!(frame(), [] as [usize; 0]);
    instance.set_property("progress", Value::Number(1.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(500);
    assert_eq!(frame(), [0]);
    // A frame in which it doesn't move, such as one that something else asked for.
    assert_eq!(frame(), [0]);
    i_slint_backend_testing::mock_elapsed_time(600);
    assert_eq!(frame(), [0]);
    assert_eq!(frame(), [0]);
    assert_eq!(frame(), [] as [usize; 0]);
}

#[test]
fn a_layer_that_an_unchosen_one_covers_leaves_its_plane_to_the_next() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in property <length> offset;
            Rectangle { x: root.offset; y: 0; width: 100px; height: 100px; animates-position: true; background: red; }
            Rectangle { x: root.offset + 50px; y: 0; width: 100px; height: 100px; animates-position: true; background: blue; }
        }
        "#,
    );
    let mut chooser = PlaneChooser::default();
    let mut frame =
        |count| chooser.choose(&candidates(&instance), count, false, 0., |_| true).layers;
    assert_eq!(frame(1), [] as [usize; 0]);
    instance.set_property("offset", Value::Number(10.)).unwrap();
    assert_eq!(frame(1), [1]);
    instance.set_property("offset", Value::Number(20.)).unwrap();
    assert_eq!(frame(2), [0, 1]);
}

#[test]
fn small_moving_layers_and_those_rendered_in_each_frame_stay_in_the_window() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in-out property <float> progress;
            animate progress { duration: 1s; }
            Rectangle { x: root.progress * 100px; y: 0; width: 50px; height: 50px; background: red; }
            Rectangle { x: root.progress * 100px; y: 100px; width: 10px; height: 10px; background: blue; }
        }
        "#,
    );
    let candidates = || candidates(&instance);
    assert_eq!(
        summary(&candidates()),
        [((0., 0., 50., 50.), vec![]), ((0., 100., 10., 10.), vec![])]
    );

    let mut chooser = PlaneChooser::default();
    let mut frame = |rendered: bool| {
        let candidates = candidates();
        let layers = chooser.choose(&candidates, 4, false, 400., |_| true).layers;
        for layer in &layers {
            chooser.shown(&candidates[*layer], rendered);
        }
        layers
    };
    assert_eq!(frame(false), [] as [usize; 0]);
    instance.set_property("progress", Value::Number(1.)).unwrap();
    for elapsed in [100, 200, 300] {
        i_slint_backend_testing::mock_elapsed_time(elapsed);
        assert_eq!(frame(true), [0]);
    }
    // Rendered in three frames in a row, until it stops.
    i_slint_backend_testing::mock_elapsed_time(400);
    assert_eq!(frame(true), [] as [usize; 0]);
    i_slint_backend_testing::mock_elapsed_time(1000);
    assert_eq!(frame(true), [] as [usize; 0]);
    assert_eq!(frame(true), [] as [usize; 0]);
    assert_eq!(frame(true), [] as [usize; 0]);

    // The next animation tries again, and a plane that shows an earlier rendering keeps it.
    instance.set_property("progress", Value::Number(0.)).unwrap();
    for elapsed in [100, 200, 300, 400] {
        i_slint_backend_testing::mock_elapsed_time(elapsed);
        assert_eq!(frame(elapsed == 100), [0]);
    }
}

#[test]
fn which_elements_count_as_animating_their_position() {
    let instance = compile(
        r#"
        component Ball inherits Rectangle {
            width: 10px;
            height: 10px;
            background: red;
            animate x { duration: 1s; }
        }
        component Orbit {
            in property <float> angle;
            Rectangle { x: root.angle * 1px; y: 160px; width: 10px; height: 10px; background: red; }
        }
        export component TestCase inherits Window {
            in property <bool> shown: true;
            in-out property <length> panel-width: 50px;
            for i in 2: Rectangle {
                x: i * 20px;
                y: 0;
                width: 10px;
                height: 10px;
                background: red;
                animate x { duration: 1s; }
            }
            if root.shown: Ball { x: 0; y: 40px; }
            Rectangle { x: mod(animation-tick() / 1ms, 10) * 1px; y: 80px; width: 10px; height: 10px; background: red; }
            Rectangle {
                x: 0;
                y: 120px;
                width: 10px;
                height: 10px;
                background: red;
                animate x, width { duration: 1s; }
            }
            Orbit { x: 0; y: 0; angle: mod(animation-tick() / 1ms, 10); }
            Rectangle {
                x: 0;
                y: 200px;
                width: root.panel-width;
                height: 10px;
                animate width { duration: 1s; }
                Rectangle { x: parent.width - 10px; width: 10px; background: red; }
            }
        }
        "#,
    );
    let candidates = candidates(&instance);
    assert_eq!(
        summary(&candidates),
        [
            ((0., 0., 10., 10.), vec![]),
            ((20., 0., 10., 10.), vec![]),
            ((0., 40., 10., 10.), vec![]),
            ((0., 80., 10., 10.), vec![]),
            ((0., 160., 10., 10.), vec![]),
        ]
    );
}

#[test]
fn layers_inside_a_layer_whose_position_animates_get_planes_while_it_rests() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in-out property <length> page-x;
            in property <length> first-x: 10px;
            in property <length> inner-x: 10px;
            Rectangle {
                x: root.first-x;
                y: 200px;
                width: 50px;
                height: 50px;
                background: green;
                cache-rendering-hint: true;
            }
            Rectangle {
                x: root.page-x;
                y: 0;
                width: 280px;
                height: 280px;
                background: white;
                animate x { duration: 1s; }
                Rectangle {
                    x: root.inner-x;
                    y: 10px;
                    width: 50px;
                    height: 50px;
                    background: red;
                    cache-rendering-hint: true;
                }
                Rectangle {
                    x: 100px;
                    y: 10px;
                    width: 50px;
                    height: 50px;
                    background: red;
                    cache-rendering-hint: true;
                }
                // Covers the second cached layer only.
                Rectangle { x: 120px; y: 30px; width: 50px; height: 50px; background: blue; }
            }
        }
        "#,
    );
    let candidates = || candidates(&instance);
    // The page's own background doesn't cover the layers inside it,
    // and the first layer counts as covered by the page only.
    assert_eq!(
        summary(&candidates()),
        [
            ((10., 200., 50., 50.), vec![1]),
            ((0., 0., 280., 280.), vec![]),
            ((10., 10., 50., 50.), vec![]),
            ((100., 10., 50., 50.), vec![]),
        ]
    );
    assert_eq!(covered(&candidates()), [false, false, false, true]);
    let parents: Vec<_> = candidates().iter().map(|candidate| candidate.parent).collect();
    assert_eq!(parents, [None, None, Some(1), Some(1)]);

    let mut chooser = PlaneChooser::default();
    let mut frame = || chooser.choose(&candidates(), 4, false, 0., |_| true).layers;
    assert_eq!(frame(), [] as [usize; 0]);
    // The first layer would need the page above it.
    instance.set_property("first-x", Value::Number(20.)).unwrap();
    instance.set_property("inner-x", Value::Number(20.)).unwrap();
    assert_eq!(frame(), [2]);
    assert_eq!(frame(), [2]);
    assert_eq!(frame(), [] as [usize; 0]);
    // The layers inside the page move with it, on its plane.
    instance.set_property("page-x", Value::Number(20.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(500);
    assert_eq!(frame(), [1]);
    i_slint_backend_testing::mock_elapsed_time(600);
    assert_eq!(frame(), [1]);
    assert_eq!(frame(), [1]);
    assert_eq!(frame(), [] as [usize; 0]);
}

#[test]
fn removing_a_candidate_removes_the_ones_it_covers() {
    let rect = |x: f32| LogicalRect::new(LogicalPoint::new(x, 0.), LogicalSize::new(100., 100.));
    let instance = compile("export component TestCase inherits Window { }");
    let layer = ItemRc::new_root(instance.item_tree());
    let candidate = |x, covered_by: Vec<usize>| PlaneCandidate {
        layer: layer.clone(),
        rect: rect(x),
        origin: LogicalPoint::new(x, 0.),
        opacity: 1.,
        cache_rendering_hint: false,
        parent: None,
        clip: LogicalRect::new(LogicalPoint::default(), LogicalSize::new(1000., 1000.)),
        covered: false,
        painted_after: LogicalRect::default(),
        blurs_after: false,
        covered_by,
    };
    // 0 is covered by 1, which is covered by 2. 3 overlaps none of them.
    let candidates = [
        candidate(0., vec![1]),
        candidate(50., vec![2]),
        candidate(120., vec![]),
        candidate(300., vec![]),
    ];

    let mut chosen = vec![0, 1, 2, 3];
    remove_covered(&candidates, &mut chosen, None);
    assert_eq!(chosen, [0, 1, 2, 3]);

    let mut chosen = vec![0, 1, 3];
    remove_covered(&candidates, &mut chosen, None);
    assert_eq!(chosen, [3]);

    let mut chosen = vec![0, 2];
    remove_covered(&candidates, &mut chosen, None);
    assert_eq!(chosen, [2]);
}

/// An item renderer that draws nothing, but reads what the rectangles draw,
/// so that the partial renderer notices when that changes.
struct ReadingRenderer<'a> {
    window: &'a WindowInner,
    rendered_elsewhere: &'a [ItemRc],
    translation: LogicalVector,
    saved: Vec<LogicalVector>,
    /// The backgrounds of the rectangles drawn, in order.
    drawn: Vec<Color>,
}

impl ItemRenderer for ReadingRenderer<'_> {
    fn draw_rectangle(
        &mut self,
        rect: Pin<&dyn RenderRectangle>,
        _: &ItemRc,
        _: LogicalSize,
        _: &CachedRenderingData,
    ) {
        self.drawn.push(rect.background().color());
    }
    fn draw_border_rectangle(
        &mut self,
        rect: Pin<&dyn RenderBorderRectangle>,
        _: &ItemRc,
        _: LogicalSize,
        _: &CachedRenderingData,
    ) {
        self.drawn.push(rect.background().color());
    }
    fn draw_window_background(
        &mut self,
        rect: Pin<&dyn RenderRectangle>,
        _: &ItemRc,
        _: LogicalSize,
        _: &CachedRenderingData,
    ) {
        rect.background();
    }
    fn draw_image(
        &mut self,
        _: Pin<&dyn RenderImage>,
        _: &ItemRc,
        _: LogicalSize,
        _: &CachedRenderingData,
    ) {
    }
    fn draw_text(
        &mut self,
        _: Pin<&dyn RenderText>,
        _: &ItemRc,
        _: LogicalSize,
        _: &CachedRenderingData,
    ) {
    }
    fn draw_text_input(&mut self, _: Pin<&TextInput>, _: &ItemRc, _: LogicalSize) {}
    fn draw_path(&mut self, _: Pin<&Path>, _: &ItemRc, _: LogicalSize) {}
    fn draw_box_shadow(&mut self, _: Pin<&BoxShadow>, _: &ItemRc, _: LogicalSize) {}
    fn visit_layer(&mut self, _: Pin<&Layer>, item_rc: &ItemRc, _: LogicalSize) -> RenderingResult {
        if self.rendered_elsewhere.contains(item_rc) {
            RenderingResult::ContinueRenderingWithoutChildren
        } else {
            RenderingResult::ContinueRenderingChildren
        }
    }
    fn combine_clip(&mut self, _: LogicalRect, _: LogicalBorderRadius) -> bool {
        true
    }
    fn get_current_clip(&self) -> LogicalRect {
        LogicalRect::new(LogicalPoint::default(), LogicalSize::new(1000., 1000.))
    }
    fn translate(&mut self, distance: LogicalVector) {
        self.translation += distance;
    }
    fn current_transform(&self) -> ItemTransform {
        ItemTransform::translation(self.translation.x, self.translation.y)
    }
    fn rotate(&mut self, _: f32) {}
    fn scale(&mut self, _: f32, _: f32) {}
    fn apply_opacity(&mut self, _: f32) {}
    fn save_state(&mut self) {
        self.saved.push(self.translation);
    }
    fn restore_state(&mut self) {
        self.translation = self.saved.pop().unwrap();
    }
    fn scale_factor(&self) -> ScaleFactor {
        ScaleFactor::new(1.)
    }
    fn draw_cached_pixmap(&mut self, _: &ItemRc, _: &dyn Fn(&mut dyn FnMut(u32, u32, &[u8]))) {}
    fn draw_string(&mut self, _: &str, _: i_slint_core::Color) {}
    fn draw_image_direct(&mut self, _: i_slint_core::graphics::Image) {}
    fn window(&self) -> &WindowInner {
        self.window
    }
    fn as_any(&mut self) -> Option<&mut dyn core::any::Any> {
        None
    }
}

impl ItemRendererFeatures for ReadingRenderer<'_> {
    const SUPPORTS_TRANSFORMATIONS: bool = false;
}

/// Renders a frame with the layers in `rendered_elsewhere` left out,
/// and returns the bounding rectangle of what it repainted as `(x, y, width, height)`.
fn render_frame(
    instance: &ComponentInstance,
    state: &PartialRenderingState,
    rendered_elsewhere: &[ItemRc],
) -> (f32, f32, f32, f32) {
    let window = WindowInner::from_pub(instance.window());
    let item_tree = instance.item_tree();
    let mut renderer = state.create_partial_renderer(ReadingRenderer {
        window,
        rendered_elsewhere,
        translation: Default::default(),
        saved: Vec::new(),
        drawn: Vec::new(),
    });
    renderer.rendered_elsewhere = rendered_elsewhere;
    let dirty_region = state.apply_dirty_region(
        &mut renderer,
        &[(ItemTreeRc::downgrade(&item_tree), LogicalPoint::default())],
        LogicalSize::new(400., 300.),
        None,
    );
    render_component_items(
        &item_tree,
        &mut renderer,
        LogicalPoint::default(),
        &window.window_adapter(),
    );
    let rect = dirty_region.bounding_rect().round();
    (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height)
}

#[test]
fn layers_rendered_elsewhere_leave_the_window_clean() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in property <length> layer-x: 10px;
            in property <color> layer-color: red;
            Rectangle { x: 0; y: 0; width: 400px; height: 300px; background: blue; }
            Rectangle {
                x: layer-x;
                y: 10px;
                width: 50px;
                height: 50px;
                animates-position: true;
                background: layer-color;
            }
            Rectangle { x: 200px; y: 200px; width: 10px; height: 10px; background: green; }
        }
        "#,
    );
    let on_plane = [candidates(&instance).remove(0).layer];
    let state = PartialRenderingState::default();
    let clean = (0., 0., 0., 0.);

    assert_eq!(render_frame(&instance, &state, &[]), (0., 0., 400., 300.));
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);

    instance.set_property("layer-x", Value::Number(100.)).unwrap();
    instance
        .set_property("layer-color", Value::Brush(Color::from_rgb_u8(0, 255, 0).into()))
        .unwrap();
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);

    // Back in the window, the layer repaints where it was and where it is.
    assert_eq!(render_frame(&instance, &state, &[]), (10., 10., 140., 50.));
    assert_eq!(render_frame(&instance, &state, &[]), clean);
}

#[test]
fn fading_layers_rendered_elsewhere_leave_the_window_clean() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in property <length> layer-x: 10px;
            in property <float> layer-opacity: 0.5;
            Rectangle { x: 0; y: 0; width: 400px; height: 300px; background: blue; }
            Rectangle {
                x: layer-x;
                y: 10px;
                width: 50px;
                height: 50px;
                animates-position: true;
                opacity: layer-opacity;
                background: red;
            }
        }
        "#,
    );
    let on_plane = [candidates(&instance).remove(0).layer];
    let state = PartialRenderingState::default();
    let clean = (0., 0., 0., 0.);

    assert_eq!(render_frame(&instance, &state, &[]), (0., 0., 400., 300.));
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);

    instance.set_property("layer-opacity", Value::Number(0.25)).unwrap();
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);
    instance.set_property("layer-x", Value::Number(100.)).unwrap();
    assert_eq!(render_frame(&instance, &state, &on_plane), clean);

    // Back in the window, the layer repaints where it was and where it is.
    assert_eq!(render_frame(&instance, &state, &[]), (10., 10., 140., 50.));
    assert_eq!(render_frame(&instance, &state, &[]), clean);
}

#[test]
fn a_covered_layer_goes_on_a_plane_with_what_paints_after_it_on_one_above() {
    let instance = compile(
        r#"
        export component TestCase inherits Window {
            in-out property <length> ball-x;
            Rectangle {
                x: root.ball-x;
                y: 0;
                width: 50px;
                height: 50px;
                background: red;
                animate x { duration: 1s; }
            }
            Rectangle { x: 20px; y: 20px; width: 100px; height: 100px; background: blue; }
            Rectangle {
                x: 300px - root.ball-x / 2;
                y: 0;
                width: 50px;
                height: 50px;
                background: green;
                animate x { duration: 1s; }
            }
        }
        "#,
    );
    let candidates = || candidates(&instance);
    assert_eq!(covered(&candidates()), [true, false]);
    assert_eq!(rounded(candidates()[0].painted_after), (20., 0., 330., 120.));

    let mut chooser = PlaneChooser::default();
    let mut frame = |count, can_split| {
        let choice = chooser.choose(&candidates(), count, can_split, 0., |_| true);
        (choice.layers, choice.split)
    };
    assert_eq!(frame(4, true), (vec![], None));
    instance.set_property("ball-x", Value::Number(100.)).unwrap();
    i_slint_backend_testing::mock_elapsed_time(100);
    assert_eq!(frame(4, false), (vec![1], None));
    i_slint_backend_testing::mock_elapsed_time(100);
    assert_eq!(frame(4, true), (vec![0, 1], Some(0)));
    // The plane above the ball takes the second plane.
    i_slint_backend_testing::mock_elapsed_time(100);
    assert_eq!(frame(2, true), (vec![0], Some(0)));
    i_slint_backend_testing::mock_elapsed_time(100);
    assert_eq!(frame(1, true), (vec![1], None));
}

#[test]
fn removing_a_candidate_after_the_split_keeps_the_ones_up_to_it() {
    let rect = |x: f32| LogicalRect::new(LogicalPoint::new(x, 0.), LogicalSize::new(100., 100.));
    let instance = compile("export component TestCase inherits Window { }");
    let layer = ItemRc::new_root(instance.item_tree());
    let candidate = |x, covered_by: Vec<usize>| PlaneCandidate {
        layer: layer.clone(),
        rect: rect(x),
        origin: LogicalPoint::new(x, 0.),
        opacity: 1.,
        cache_rendering_hint: false,
        parent: None,
        clip: LogicalRect::new(LogicalPoint::default(), LogicalSize::new(1000., 1000.)),
        covered: false,
        painted_after: LogicalRect::default(),
        blurs_after: false,
        covered_by,
    };
    // 0 and 1 are covered by 2, which is covered by 3.
    let candidates = [
        candidate(0., vec![1, 2]),
        candidate(10., vec![2]),
        candidate(20., vec![3]),
        candidate(30., vec![]),
    ];
    // What paints after 1 goes on a plane above it, 2 and 3 included.
    let mut chosen = vec![0, 1];
    remove_covered(&candidates, &mut chosen, Some(1));
    assert_eq!(chosen, [0, 1]);
    // 2 is on a plane above the window's, under 3.
    let mut chosen = vec![0, 1, 2];
    remove_covered(&candidates, &mut chosen, Some(1));
    assert_eq!(chosen, [0, 1]);
    // 1 stays in the window, beneath 0.
    let mut chosen = vec![0, 2, 3];
    remove_covered(&candidates, &mut chosen, Some(2));
    assert_eq!(chosen, [2, 3]);
}

/// The backgrounds that a frame draws on `side` of `split`, with nothing on planes.
fn drawn_on_side(instance: &ComponentInstance, split: &ItemRc, side: SplitSide) -> Vec<Color> {
    let window = WindowInner::from_pub(instance.window());
    let item_tree = instance.item_tree();
    let state = PartialRenderingState::default();
    let mut renderer = state.create_partial_renderer(ReadingRenderer {
        window,
        rendered_elsewhere: &[],
        translation: Default::default(),
        saved: Vec::new(),
        drawn: Vec::new(),
    });
    renderer.split = Some(Box::new(WindowSplit::new(split, side)));
    state.apply_dirty_region(
        &mut renderer,
        &[(ItemTreeRc::downgrade(&item_tree), LogicalPoint::default())],
        LogicalSize::new(400., 300.),
        None,
    );
    render_component_items(
        &item_tree,
        &mut renderer,
        LogicalPoint::default(),
        &window.window_adapter(),
    );
    renderer.into_inner().drawn
}

#[test]
fn a_split_window_draws_each_item_on_one_side() {
    let instance = compile(
        r#"
        component Ball inherits Rectangle {
            width: 50px;
            height: 50px;
            Rectangle { background: red; }
        }
        export component TestCase inherits Window {
            in-out property <length> ball-x;
            Rectangle { background: #100000; }
            Rectangle {
                background: #200000;
                Rectangle { background: #300000; }
                Ball { x: root.ball-x; y: 0; animate x { duration: 1s; } }
                Rectangle { background: #400000; }
                for i in 2: Rectangle { background: i == 0 ? #500000 : #600000; }
            }
            Rectangle { background: #700000; }
        }
        "#,
    );
    let ball = candidates(&instance)[0].layer.clone();
    let colors = |colors: &[u32]| -> Vec<Color> {
        colors.iter().map(|color| Color::from_argb_encoded(0xff000000 | color)).collect()
    };
    assert_eq!(
        drawn_on_side(&instance, &ball, SplitSide::Before),
        colors(&[0x100000, 0x200000, 0x300000])
    );
    assert_eq!(
        drawn_on_side(&instance, &ball, SplitSide::After),
        colors(&[0x400000, 0x500000, 0x600000, 0x700000])
    );
}
