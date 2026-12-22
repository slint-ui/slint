// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

use std::cell::RefCell;
use std::path::PathBuf;

use i_slint_compiler::object_tree::ElementLocation;
use i_slint_core::InternalToken;
use i_slint_core::item_tree::{ItemTreeRc, ItemWeak};
use i_slint_core::items::ItemRc;
use i_slint_core::lengths::{LogicalPoint, LogicalVector};
use i_slint_core::model::{ModelRc, VecModel};
use i_slint_core::window::{WindowAdapterRc, WindowInner};
use slint_interpreter::{ComponentHandle as _, Struct, Value};

/// What the inspector overlay highlights.
#[derive(Clone)]
pub enum Highlight {
    /// Every instance of the element defined at this location.
    Source(ElementLocation),
    /// A single item.
    Item(ItemWeak),
}

fn popup_offset(item: &ItemRc) -> LogicalVector {
    let origin = LogicalPoint::default();
    item.map_to_native_window(origin) - item.map_to_window(origin)
}

pub struct InspectorOverlay {
    component: slint_interpreter::ComponentInstance,
    item_tree: ItemTreeRc,
    window_adapter: WindowAdapterRc,
    user_instance: RefCell<Option<slint_interpreter::Weak<slint_interpreter::ComponentInstance>>>,
    highlight: RefCell<Option<Highlight>>,
    hover: RefCell<Option<ItemWeak>>,
}

impl InspectorOverlay {
    pub async fn new(window: &i_slint_core::api::Window) -> anyhow::Result<Self> {
        let compiler = slint_interpreter::Compiler::default();
        let compilation_result = compiler
            .build_from_source(
                include_str!("inspector.slint").into(),
                PathBuf::from("inspector.slint"),
            )
            .await;
        if compilation_result.has_errors() {
            compilation_result.print_diagnostics();
            anyhow::bail!("Cannot compile inspector overlay");
        }
        let definition = compilation_result
            .component("InspectorOverlay")
            .ok_or_else(|| anyhow::anyhow!("Inspector overlay component is missing"))?;
        let component = definition
            .create_detached_with_existing_window(window, InternalToken)
            .map_err(|error| anyhow::anyhow!("Cannot create inspector overlay: {error}"))?;
        let item_tree = component.as_item_tree(InternalToken);
        let window_adapter = WindowInner::from_pub(window).window_adapter();
        Ok(Self {
            component,
            item_tree,
            window_adapter,
            user_instance: RefCell::default(),
            highlight: RefCell::default(),
            hover: RefCell::default(),
        })
    }

    pub fn attach(&self) -> anyhow::Result<()> {
        WindowInner::from_pub(self.window_adapter.window())
            .add_overlay(&self.item_tree)
            .map_err(|error| anyhow::anyhow!("Cannot show inspector overlay: {error}"))
    }

    pub fn detach(&self) {
        WindowInner::from_pub(self.window_adapter.window()).clear_overlays();
    }

    /// Highlights `highlight` over `user_instance`, unless a hover is set.
    pub fn update(
        &self,
        user_instance: Option<&slint_interpreter::ComponentInstance>,
        highlight: Option<&Highlight>,
    ) {
        *self.user_instance.borrow_mut() = user_instance.map(|instance| instance.as_weak());
        *self.highlight.borrow_mut() = highlight.cloned();
        self.redraw();
    }

    /// Highlights only `item` while it is `Some`, in place of the highlight given to [`Self::update`].
    pub fn set_hover(&self, item: Option<ItemWeak>) {
        if *self.hover.borrow() == item {
            return;
        }
        *self.hover.borrow_mut() = item;
        self.redraw();
    }

    fn redraw(&self) {
        let highlight = self
            .hover
            .borrow()
            .clone()
            .map(Highlight::Item)
            .or_else(|| self.highlight.borrow().clone());
        let highlight = self.user_instance.borrow().clone().zip(highlight);
        self.component
            .set_callback("highlight-positions", move |_| {
                let Some((instance, highlight)) = highlight
                    .as_ref()
                    .and_then(|(instance, highlight)| Some((instance.upgrade()?, highlight)))
                else {
                    return Value::Model(ModelRc::default());
                };
                let geometries = match highlight {
                    Highlight::Source(location) => instance.component_positions(location),
                    Highlight::Item(item) => {
                        item.track_existence();
                        item.upgrade()
                            // An item of another window, such as a native popup's, has other coordinates.
                            .filter(|item| {
                                item.window_adapter().is_some_and(|adapter| {
                                    std::rc::Rc::ptr_eq(
                                        &adapter,
                                        &WindowInner::from_pub(instance.window()).window_adapter(),
                                    )
                                })
                            })
                            .and_then(|item| {
                                let mut position = instance.item_position(&item, InternalToken)?;
                                position.rect.origin += popup_offset(&item);
                                Some(position)
                            })
                            .into_iter()
                            .collect()
                    }
                };
                let highlights: Vec<Value> = geometries
                    .into_iter()
                    .map(|geometry| {
                        Value::Struct(Struct::from_iter([
                            ("x".into(), Value::Number(geometry.rect.origin.x.into())),
                            ("y".into(), Value::Number(geometry.rect.origin.y.into())),
                            ("width".into(), Value::Number(geometry.rect.size.width.into())),
                            ("height".into(), Value::Number(geometry.rect.size.height.into())),
                            ("angle".into(), Value::Number(geometry.angle.into())),
                        ]))
                    })
                    .collect();
                Value::Model(ModelRc::new(VecModel::from(highlights)))
            })
            .unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl InspectorOverlay {
        /// Returns the rectangles on screen, as `[x, y, width, height]`.
        pub(crate) fn drawn(&self) -> Vec<[f32; 4]> {
            i_slint_core::item_tree::ensure_item_tree_instantiated(&self.item_tree);
            let root = ItemRc::new_root(self.item_tree.clone());
            std::iter::successors(root.first_child(), |item| item.next_sibling())
                .map(|item| {
                    let geometry = item.geometry();
                    [
                        geometry.origin.x,
                        geometry.origin.y,
                        geometry.size.width,
                        geometry.size.height,
                    ]
                })
                .collect()
        }
    }

    const SOURCE: &str = r#"
        import { ListView } from "std-widgets.slint";
        export component App inherits Window {
            width: 100px;
            height: 100px;
            in property <bool> shown: true;
            in property <length> popup-x: 50px;
            in property <[int]> rows: [1, 2, 3];
            if root.shown: Rectangle { x: 10px; y: 20px; width: 30px; height: 40px; }
            ListView {
                x: 0;
                y: 60px;
                width: 40px;
                height: 40px;
                for row in root.rows: list-row := Rectangle { height: 10px; }
            }
            popup := PopupWindow {
                x: root.popup-x;
                y: 60px;
                width: 30px;
                height: 30px;
                close-policy: no-auto-close;
                Rectangle { x: 5px; y: 6px; width: 10px; height: 12px; }
            }
            public function open() { popup.show(); }
            public function close() { popup.close(); }
        }
    "#;

    fn preview() -> (slint_interpreter::ComponentInstance, InspectorOverlay) {
        i_slint_backend_testing::init_no_event_loop();
        let result = i_slint_compiler::poll_ready(
            slint_interpreter::Compiler::default()
                .build_from_source(SOURCE.into(), "app.slint".into()),
        );
        assert!(!result.has_errors(), "{:?}", result.diagnostics().collect::<Vec<_>>());
        let app = result.component("App").unwrap().create().unwrap();
        app.show().unwrap();
        let overlay = i_slint_compiler::poll_ready(InspectorOverlay::new(app.window())).unwrap();
        overlay.attach().unwrap();
        (app, overlay)
    }

    fn first_child(item_tree: ItemTreeRc) -> ItemWeak {
        i_slint_core::item_tree::ensure_item_tree_instantiated(&item_tree);
        ItemRc::new_root(item_tree).first_child().unwrap().downgrade()
    }

    /// The highlight goes with its element, without a new `update`.
    #[test]
    fn a_removed_element_is_not_highlighted() {
        let (app, overlay) = preview();
        let element = first_child(app.as_item_tree(InternalToken));
        overlay.update(Some(&app), Some(&Highlight::Item(element)));
        assert_eq!(overlay.drawn(), [[10., 20., 30., 40.]]);
        app.set_property("shown", Value::Bool(false)).unwrap();
        assert!(overlay.drawn().is_empty());
    }

    /// A popup shown inside the main window offsets the highlight of its elements.
    #[test]
    fn an_element_of_a_popup_is_highlighted_in_place() {
        let (app, overlay) = preview();
        app.invoke("open", &[]).unwrap();
        let popup = WindowInner::from_pub(app.window()).sub_windows()[0].component.clone();
        overlay.update(Some(&app), Some(&Highlight::Item(first_child(popup))));
        assert_eq!(overlay.drawn(), [[55., 66., 10., 12.]]);
        app.set_property("popup-x", Value::Number(20.)).unwrap();
        i_slint_backend_testing::mock_elapsed_time(1);
        assert_eq!(overlay.drawn(), [[25., 66., 10., 12.]]);
        app.invoke("close", &[]).unwrap();
        assert!(overlay.drawn().is_empty());
    }

    /// Instantiating a `ListView` doesn't depend on its model, so its rows need their own tracking.
    #[test]
    fn a_removed_list_view_row_is_not_highlighted() {
        let (app, overlay) = preview();
        let rows = std::rc::Rc::new(VecModel::from(vec![Value::Number(1.), Value::Number(2.)]));
        app.set_property("rows", Value::Model(ModelRc::from(rows.clone()))).unwrap();
        let row = find_row(app.as_item_tree(InternalToken)).unwrap();
        overlay.update(Some(&app), Some(&Highlight::Item(row)));
        assert_eq!(overlay.drawn().len(), 1);
        rows.remove(0);
        assert!(overlay.drawn().is_empty());
    }

    /// Returns the first item that is 10px high.
    fn find_row(item_tree: ItemTreeRc) -> Option<ItemWeak> {
        fn find(item: ItemRc) -> Option<ItemRc> {
            if item.geometry().size.height == 10. {
                return Some(item);
            }
            std::iter::successors(item.first_child(), |child| child.next_sibling()).find_map(find)
        }
        i_slint_core::item_tree::ensure_item_tree_instantiated(&item_tree);
        find(ItemRc::new_root(item_tree)).map(|item| item.downgrade())
    }
}
