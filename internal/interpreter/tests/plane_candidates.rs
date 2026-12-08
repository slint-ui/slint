// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

//! `i_slint_core::planes` on the item trees the compiler produces.

#![cfg(feature = "internal")]

use i_slint_backend_testing::ElementRoot;
use i_slint_compiler::project_file::{Overrides, ProjectFileData};
use i_slint_core::api::LogicalSize;
use i_slint_core::item_tree::ItemTreeRc;
use i_slint_core::lengths::LogicalPoint;
use i_slint_core::planes::{PlaneCandidate, plane_candidates, remove_covered};
use i_slint_core::window::WindowInner;
use slint_interpreter::{Compiler, ComponentHandle, ComponentInstance};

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
    instance.window().set_size(LogicalSize::new(400., 300.));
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
        .map(|candidate| {
            let rect = candidate.rect.round();
            (
                (rect.origin.x, rect.origin.y, rect.size.width, rect.size.height),
                candidate.covered_by.clone(),
            )
        })
        .collect()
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
fn later_content_that_overlaps_disqualifies() {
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
    assert_eq!(summary(&candidates(&instance)), [((200., 0., 100., 100.), vec![])]);
}

#[test]
fn content_that_draws_nothing_does_not_disqualify() {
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
    assert_eq!(summary(&candidates(&instance)), [((0., 0., 100., 100.), vec![])]);
}

#[test]
fn layers_under_transforms_opacity_caching_or_blurs_are_not_candidates() {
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
            Rectangle { x: 120px; y: 0; width: 50px; height: 50px; animates-position: true; opacity: 0.5; }
            Rectangle {
                x: 180px;
                y: 0;
                width: 50px;
                height: 50px;
                cache-rendering-hint: true;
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
fn clipped_layers_are_not_candidates() {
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
    assert_eq!(
        summary(&candidates(&instance)),
        [
            ((0., 60., 50., 30.), vec![]),
            ((220., 20., 60., 60.), vec![]),
            ((350., 0., 100., 50.), vec![])
        ]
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
    assert_eq!(summary(&candidates(&instance)), [((300., 0., 50., 50.), vec![])]);
}

#[test]
fn removing_a_candidate_removes_the_ones_it_covers() {
    let rect = |x: f32| {
        i_slint_core::lengths::LogicalRect::new(
            LogicalPoint::new(x, 0.),
            i_slint_core::lengths::LogicalSize::new(100., 100.),
        )
    };
    let instance = compile("export component TestCase inherits Window { }");
    let layer = i_slint_core::items::ItemRc::new_root(instance.item_tree());
    let candidate = |x, covered_by: Vec<usize>| PlaneCandidate {
        layer: layer.clone(),
        rect: rect(x),
        origin: LogicalPoint::new(x, 0.),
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
    remove_covered(&candidates, &mut chosen);
    assert_eq!(chosen, [0, 1, 2, 3]);

    let mut chosen = vec![0, 1, 3];
    remove_covered(&candidates, &mut chosen);
    assert_eq!(chosen, [3]);

    let mut chosen = vec![0, 2];
    remove_covered(&candidates, &mut chosen);
    assert_eq!(chosen, [2]);
}
