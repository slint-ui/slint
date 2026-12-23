// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// cSpell: ignore CBDT frameless glyf qbrush qdrag qimage qpointf qvariant qwidgetsize sbix svgz Nesw qsize qstring

use cpp::*;
use i_slint_common::sharedfontique::HashedBlob;
use i_slint_core::DataTransfer;
use i_slint_core::cursor::{MouseCursorHandling, MouseCursorInner, scaled_hotspot};
use i_slint_core::graphics::cache::{ImageCaches, LastDrawing, RendererImageCache};
use i_slint_core::graphics::rendering_metrics_collector::{
    RenderingMetrics, RenderingMetricsCollector,
};
use i_slint_core::graphics::{
    Brush, Color, ImageCacheKey, IntSize, Point, Rgba8Pixel, SharedImageBuffer, SharedPixelBuffer,
    euclid,
};
use i_slint_core::input::{
    BackendDragEvent, BackendMouseEvent, InternalKeyEvent, KeyEvent, KeyEventType, TouchPhase,
};
use i_slint_core::item_rendering::{
    CachedRenderingData, ItemCache, ItemRenderer, RenderBorderRectangle, RenderImage,
    RenderRectangle, RenderText,
};
use i_slint_core::item_tree::{
    ItemTreeRc, ItemTreeRef, ItemTreeRefPin, ItemTreeWeak, ParentItemTraversalMode,
};
use i_slint_core::items::{
    self, AllowedDragActions, BuiltInMouseCursor, DragAction, DropEvent, FillRule, ImageRendering,
    ItemRc, ItemRef, Layer, LineCap, LineJoin, Opacity, PointerEventButton, RenderingResult,
};
use i_slint_core::layout::Orientation;
use i_slint_core::lengths::{
    LogicalBorderRadius, LogicalLength, LogicalPoint, LogicalRect, LogicalSize, LogicalVector,
    PhysicalPx, ScaleFactor, logical_size_from_api,
};
use i_slint_core::platform::{PlatformError, WindowEvent};
use i_slint_core::string::ToSharedString;
use i_slint_core::textlayout::sharedparley::{self, GlyphRenderer, fontique, parley};
use i_slint_core::window::{
    DragRequest, WindowAdapter, WindowAdapterInternal, WindowInner, WindowKind,
};
use i_slint_core::{ImageInner, SharedString};

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::pin::Pin;
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use crate::key_generated::{self, Qt_WindowType_Popup, Qt_WindowType_ToolTip};
use i_slint_core::renderer::Renderer;

cpp! {{
    // Note: Do not include <QtWidgets> to avoid inclusion of gl.h (see #10989).
    #include <QtCore/QBasicTimer>
    #include <QtCore/QBuffer>
    #include <QtCore/QEvent>
    #include <QtCore/QFileInfo>
    #include <QtCore/QMutex>
    #include <QtCore/QPointer>
    #include <QtCore/QThread>
    #include <QtCore/QTimer>
    #include <QtCore/QMimeData>
    #include <QtCore/QStringList>
    #include <QtCore/QUrl>
    #include <QtGui/QAccessible>
    #include <QtGui/QCursor>
    #include <QtGui/QDesktopServices>
    #include <QtGui/QDrag>
    #include <QtGui/QDragEnterEvent>
    #include <QtGui/QDragLeaveEvent>
    #include <QtGui/QDragMoveEvent>
    #include <QtGui/QDropEvent>
    #include <QtGui/QIconEngine>
    #include <QtGui/QImageReader>
    #include <QtGui/QPaintEngine>
    #include <QtGui/QPainter>
    #include <QtGui/QPainterPath>
    #include <QtGui/QResizeEvent>
    #include <QtGui/QScreen>
    #include <QtGui/QTextLayout>
    #include <QtGui/QWindow>
    #include <QtWidgets/QGesture>
    #include <QtWidgets/QCheckBox>
    #include <QtWidgets/QComboBox>
    #include <QtWidgets/QGraphicsBlurEffect>
    #include <QtWidgets/QGraphicsPixmapItem>
    #include <QtWidgets/QGraphicsScene>
    #include <QtWidgets/QGroupBox>
    #include <QtWidgets/QLineEdit>
    #include <QtWidgets/QProgressBar>
    #include <QtWidgets/QPushButton>
    #include <QtWidgets/QSpinBox>


    #include <cmath>
    #include <memory>

    void ensure_initialized(bool from_qt_backend);

    using QPainterPtr = std::unique_ptr<QPainter>;

    struct TimerHandler : QObject {
        QBasicTimer timer;
        static TimerHandler& instance() {
            static TimerHandler instance;
            return instance;
        }

        void timerEvent(QTimerEvent *event) override {
            if (event->timerId() != timer.timerId()) {
                QObject::timerEvent(event);
                return;
            }
            timer.stop();
            rust!(Slint_timerEvent [] { timer_event() });
        }

    };

    struct SlintWidget : QWidget {
        void *rust_window = nullptr;
        bool isMouseButtonDown = false;
        QRect ime_position;
        QString ime_text;
        int ime_cursor = 0;
        int ime_anchor = 0;

        SlintWidget() {
            setMouseTracking(true);
            setFocusPolicy(Qt::StrongFocus);
            setAttribute(Qt::WA_TranslucentBackground);
            // WA_TranslucentBackground sets WA_NoSystemBackground, but we actually need WA_NoSystemBackground
            // to draw the window background which is set on the palette.
            // (But the window background might not be opaque)
            setAttribute(Qt::WA_NoSystemBackground, false);
            setAcceptDrops(true);
            grabGesture(Qt::PinchGesture);
        }

        void paintEvent(QPaintEvent *) override {
            if (!rust_window)
                return;
            auto painter = std::unique_ptr<QPainter>(new QPainter(this));
            painter->setClipRect(rect());
            painter->setRenderHints(QPainter::Antialiasing | QPainter::SmoothPixmapTransform);
            QPainterPtr *painter_ptr = &painter;
            rust!(Slint_paintEvent [rust_window: *const QtWindow as "void*", painter_ptr: &mut QPainterPtr as "QPainterPtr*"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.paint_event(std::mem::take(painter_ptr))
            });
        }

        void contextMenuEvent(QContextMenuEvent * event) override {
            if (!rust_window)
                return;

            // On Windows, Shift+F10 under Qt results in a contextMenuEvent, but no
            // actual key press event (See also #11591)!
            // So we handle this event here and translate it to a Menu key event, which is the
            // most similar to a context menu event we have in Slint.
#ifdef WIN32
            // we already handle right-click events for the context menu
            if (event->reason() != QContextMenuEvent::Reason::Mouse) {
                rust!(Slint_contextMenuEvent [rust_window: *const QtWindow as "void*"] {
                    let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                    rust_window.context_menu_event();
                });
            }
#endif
            event->accept();
        }

        void resizeEvent(QResizeEvent *) override {
            if (!rust_window)
                return;

            // On windows, the size in the event is not reliable during
            // fullscreen changes. Querying the widget itself seems to work
            // better, see: https://stackoverflow.com/questions/52157587/why-qresizeevent-qwidgetsize-gives-different-when-fullscreen
            QSize size = this->size();
            rust!(Slint_resizeEvent [rust_window: *const QtWindow as "void*", size: qttypes::QSize as "QSize"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.resize_event(size)
            });
        }

        /// If this window is a PopupWindow and the mouse event is outside of the popup, then adjust the event to map to the parent window
        /// Returns the position and the rust_window to which we need to deliver the event
        std::tuple<QPoint, void*> adjust_mouse_event_to_popup_parent(QMouseEvent *event) {
            auto pos = event->pos();
            if (auto p = dynamic_cast<const SlintWidget*>(parent()); p && !rect().contains(pos)) {
    #if QT_VERSION >= QT_VERSION_CHECK(6, 0, 0)
                QPoint eventPos = event->globalPosition().toPoint();
    #else
                QPoint eventPos = event->globalPos();
    #endif
                while (auto pp = dynamic_cast<const SlintWidget*>(p->parent())) {
                    if (p->rect().contains(p->mapFromGlobal(eventPos)))
                        break;
                    p = pp;
                }
                return { p->mapFromGlobal(eventPos), p->rust_window };
            } else {
                return { pos, rust_window };
            }
        }

        void mousePressEvent(QMouseEvent *event) override {
            isMouseButtonDown = true;
            auto [pos, rust_window] = adjust_mouse_event_to_popup_parent(event);
            if (!rust_window)
                return;
            int button = event->button();
            rust!(Slint_mousePressEvent [rust_window: *const QtWindow as "void*", pos: qttypes::QPoint as "QPoint", button: u32 as "int" ] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                let position = LogicalPoint::new(pos.x as _, pos.y as _);
                let button = from_qt_button(button);
                rust_window.mouse_event(BackendMouseEvent::Pressed{ position, button, click_count: 0, touch_finger_id: 0 })
            });
        }
        void mouseReleaseEvent(QMouseEvent *event) override {
            auto [pos, rust_window] = adjust_mouse_event_to_popup_parent(event);
            if (!rust_window)
                return;

            // HACK: Qt on windows is a bit special when clicking on the window
            //       close button and when the resulting close event is ignored.
            //       In that case a release event that was not preceded by
            //       a press event is sent on Windows.
            //       This confuses Slint, so eat this event.
            //
            //       One example is a popup is shown in the close event that
            //       then ignores the close request to ask the user what to
            //       do. The stray release event will then close the popup
            //       straight away
            //
            //       However, we must still forward the event to the right popup menu
            //       that's why we compare rust_window with this->rust_window
            if (!isMouseButtonDown && rust_window == this->rust_window) {
                return;
            }
            isMouseButtonDown = event->button() != Qt::NoButton;

            int button = event->button();
            rust!(Slint_mouseReleaseEvent [rust_window: *const QtWindow as "void*", pos: qttypes::QPoint as "QPoint", button: u32 as "int" ] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                let position = LogicalPoint::new(pos.x as _, pos.y as _);
                let button = from_qt_button(button);
                rust_window.mouse_event(BackendMouseEvent::Released{ position, button, click_count: 0, touch_finger_id: 0 })
            });
        }
        void mouseMoveEvent(QMouseEvent *event) override {
            auto [pos, rust_window] = adjust_mouse_event_to_popup_parent(event);
            if (!rust_window)
                return;
            rust!(Slint_mouseMoveEvent [rust_window: *const QtWindow as "void*", pos: qttypes::QPoint as "QPoint"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                let position = LogicalPoint::new(pos.x as _, pos.y as _);
                rust_window.mouse_event(BackendMouseEvent::Moved{position, touch_finger_id: 0})
            });
        }
        void wheelEvent(QWheelEvent *event) override {
            if (!rust_window)
                return;
            int phase = event->phase();
            QPointF pos = event->position();
            QPoint delta = event->pixelDelta();
            if (delta.isNull()) {
                delta = event->angleDelta();
            }
            rust!(Slint_mouseWheelEvent [rust_window: *const QtWindow as "void*", pos: qttypes::QPointF as "QPointF", delta: qttypes::QPoint as "QPoint", phase: usize as "int"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                let position = LogicalPoint::new(pos.x as _, pos.y as _);
                let phase = match phase as _ {
                    // If we don't know the scroll phase, this is likely a mouse wheel scroll, which
                    // should be mapped to TouchPhase::Moved to align with the winit backend.
                    key_generated::Qt_ScrollPhase_NoScrollPhase => TouchPhase::Moved,
                    key_generated::Qt_ScrollPhase_ScrollBegin => TouchPhase::Started,
                    key_generated::Qt_ScrollPhase_ScrollUpdate => TouchPhase::Moved,
                    key_generated::Qt_ScrollPhase_ScrollEnd => TouchPhase::Ended,
                    key_generated::Qt_ScrollPhase_ScrollMomentum => return,
                    _ => {
                        println!("Unhandled phase: {}", phase);
                        TouchPhase::Cancelled
                    },
                };
                rust_window.mouse_event(BackendMouseEvent::Wheel{position, delta_x: delta.x as _, delta_y: delta.y as _, phase})
            });
        }
        void leaveEvent(QEvent *) override {
            if (!rust_window)
                return;
            rust!(Slint_mouseLeaveEvent [rust_window: *const QtWindow as "void*"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.mouse_event(BackendMouseEvent::Exit)
            });
        }

        // Translates a QDragMoveEvent (DragEnter is a subclass) into Slint's MouseEvent::DragMove
        // and reports the negotiated drop action back to Qt. `is_drop` switches to MouseEvent::Drop.
        Qt::DropAction dispatchDragEvent(QDropEvent *event, bool is_drop) {
            if (!rust_window)
                return Qt::IgnoreAction;
            const QMimeData *mime = event->mimeData();
            QString text = mime->hasText() ? mime->text() : QString();
            QImage image = mime->hasImage() ? qvariant_cast<QImage>(mime->imageData()) : QImage();
            QStringList files;
            if (mime->hasUrls()) {
                const QList<QUrl> urls = mime->urls();
                for (const QUrl &url : urls) {
                    if (!url.isLocalFile()) {
                        // Only represent the drop as files when every URL is a local
                        // file, so an application never sees a partial file list.
                        files.clear();
                        break;
                    }
                    files << url.toLocalFile();
                }
            }
    #if QT_VERSION >= QT_VERSION_CHECK(6, 0, 0)
            QPoint pos = event->position().toPoint();
    #else
            QPoint pos = event->pos();
    #endif
            int allowed = int(event->possibleActions());
            int proposed = int(event->proposedAction());
            int chosen = rust!(Slint_dragEvent [
                rust_window: *const QtWindow as "void*",
                pos: qttypes::QPoint as "QPoint",
                text: qttypes::QString as "QString",
                image: qttypes::QImage as "QImage",
                files: qttypes::QStringList as "QStringList",
                allowed: u32 as "int",
                proposed: u32 as "int",
                is_drop: bool as "bool"
            ] -> u32 as "int" {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.drag_event(pos, text.clone(), image.clone(), files.clone(), allowed, proposed, is_drop)
            });
            return Qt::DropAction(chosen);
        }

        void dragEnterEvent(QDragEnterEvent *event) override {
            // Accept unconditionally: ignoring here kills the whole gesture for this widget,
            // so a DropArea further along the cursor's path would never see the drag. Per-
            // position feedback is carried by setDropAction (Qt::IgnoreAction = no-drop cursor).
            event->setDropAction(dispatchDragEvent(event, false));
            event->accept();
        }

        void dragMoveEvent(QDragMoveEvent *event) override {
            event->setDropAction(dispatchDragEvent(event, false));
            event->accept();
        }

        void dragLeaveEvent(QDragLeaveEvent *) override {
            if (!rust_window)
                return;
            rust!(Slint_dragLeaveEvent [rust_window: *const QtWindow as "void*"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.drag_leave_event()
            });
        }

        void dropEvent(QDropEvent *event) override {
            Qt::DropAction chosen = dispatchDragEvent(event, true);
            if (chosen != Qt::IgnoreAction) {
                event->setDropAction(chosen);
                event->accept();
            } else {
                event->ignore();
            }
        }

        void keyPressEvent(QKeyEvent *event) override {
            if (!rust_window)
                return;
            QString text =  event->text();
            int key = event->key();
            bool repeat = event->isAutoRepeat();
            rust!(Slint_keyPress [rust_window: *const QtWindow as "void*", key: i32 as "int", text: qttypes::QString as "QString", repeat: bool as "bool"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.key_event(key, text.clone(), false, repeat);
            });
        }
        void keyReleaseEvent(QKeyEvent *event) override {
            if (!rust_window)
                return;
            // Qt sends repeated releases together with presses for auto-repeat events, but Slint only sends presses in that case.
            // This matches the behavior of at least winit, Web and Android.
            if (event->isAutoRepeat())
                return;

            QString text =  event->text();
            int key = event->key();
            rust!(Slint_keyRelease [rust_window: *const QtWindow as "void*", key: i32 as "int", text: qttypes::QString as "QString"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.key_event(key, text.clone(), true, false);
            });
        }

        void changeEvent(QEvent *event) override {
            if (!rust_window)
                return QWidget::changeEvent(event);

            if (event->type() == QEvent::ActivationChange) {
                bool active = isActiveWindow();
                rust!(Slint_updateWindowActivation [rust_window: *const QtWindow as "void*", active: bool as "bool"] {
                    let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                    rust_window.window.dispatch_event(WindowEvent::WindowActiveChanged(active));
                });
            }

            // Entering fullscreen, maximizing or minimizing the window will
            // trigger a change event. We need to update the internal window
            // state to match the actual window state.
            if (event->type() == QEvent::WindowStateChange)
            {
                rust!(Slint_syncWindowState [rust_window: *const QtWindow as "void*"]{
                    let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                    rust_window.window_state_event();
                });
            }


            QWidget::changeEvent(event);
        }

        void closeEvent(QCloseEvent *event) override {
            if (!rust_window)
                return;
            rust!(Slint_requestClose [rust_window: *const QtWindow as "void*"] {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                rust_window.window.dispatch_event(WindowEvent::CloseRequested);
            });
            event->ignore();
        }

        QSize sizeHint() const override {
            if (!rust_window)
                return {};
            auto preferred_size = rust!(Slint_sizeHint [rust_window: *const QtWindow as "void*"] -> qttypes::QSize as "QSize" {
                let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                let window_inner = WindowInner::from_pub(&rust_window.window);
                let component_rc = window_inner.component();
                let component = ItemTreeRc::borrow_pin(&component_rc);
                let layout_info_h = component.as_ref().layout_info(Orientation::Horizontal);
                let width = layout_info_h.preferred_bounded();
                let layout_info_v = match window_inner.window_item() {
                    // The height may depend on the width, so query it at the preferred width.
                    // Restore the width afterwards: it may hold a size set before the window is shown.
                    Some(window_item) => {
                        let current_width = window_item.as_pin_ref().width();
                        window_item.width.set(LogicalLength::new(width));
                        let layout_info_v = component.as_ref().layout_info(Orientation::Vertical);
                        window_item.width.set(current_width);
                        layout_info_v
                    }
                    None => component.as_ref().layout_info(Orientation::Vertical),
                };
                qttypes::QSize {
                    width: width as _,
                    height: layout_info_v.preferred_bounded() as _,
                }
            });
            if (!preferred_size.isEmpty()) {
                return preferred_size;
            } else {
                return QWidget::sizeHint();
            }
        }

        QVariant inputMethodQuery(Qt::InputMethodQuery query) const override {
            switch (query) {
            case Qt::ImCursorRectangle: return ime_position;
            case Qt::ImCursorPosition: return ime_cursor;
            case Qt::ImSurroundingText: return ime_text;
            case Qt::ImCurrentSelection: return ime_text.mid(qMin(ime_cursor, ime_anchor), qAbs(ime_cursor - ime_anchor));
            case Qt::ImAnchorPosition: return ime_anchor;
            case Qt::ImTextBeforeCursor: return ime_text.left(ime_cursor);
            case Qt::ImTextAfterCursor: return ime_text.mid(ime_cursor);
            default: break;
            }
            return QWidget::inputMethodQuery(query);
        }

        void inputMethodEvent(QInputMethodEvent *event) override {
            if (!rust_window)
                return;
            QString commit_string = event->commitString();
            QString preedit_string = event->preeditString();
            QStringView ime_text(this->ime_text);
            int utf16_start = qBound(0, ime_cursor + event->replacementStart(), int(ime_text.size()));
            int utf16_length = qBound(0, event->replacementLength(), int(ime_text.size()) - utf16_start);
            int replacement_start = utf16_start < ime_cursor ?
                -ime_text.mid(utf16_start, ime_cursor - utf16_start).toUtf8().size() :
                ime_text.mid(ime_cursor, utf16_start - ime_cursor).toUtf8().size();
            int replacement_length = ime_text.mid(utf16_start, utf16_length).toUtf8().size();
            int preedit_cursor = -1;
            for (const QInputMethodEvent::Attribute &attribute: event->attributes()) {
                if (attribute.type == QInputMethodEvent::Cursor) {
                    if (attribute.length > 0) {
                        preedit_cursor = QStringView(preedit_string).left(attribute.start).toUtf8().size();
                    }
                }
            }
            event->accept();
            rust!(Slint_inputMethodEvent [rust_window: *const QtWindow as "void*", commit_string: qttypes::QString as "QString",
                preedit_string: qttypes::QString as "QString", replacement_start: i32 as "int", replacement_length: i32 as "int",
                preedit_cursor: i32 as "int"] {
                    let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                    let mut key_event = KeyEvent::default();
                    key_event.text = i_slint_core::format!("{}", commit_string);
                    let event = InternalKeyEvent {
                        key_event,
                        event_type: KeyEventType::UpdateComposition,
                        preedit_text: i_slint_core::format!("{}", preedit_string),
                        preedit_selection: (preedit_cursor >= 0).then_some(preedit_cursor..preedit_cursor),
                        replacement_range: (!commit_string.is_empty() || !preedit_string.is_empty() || preedit_cursor >= 0)
                        .then_some(replacement_start..replacement_start+replacement_length),
                        ..Default::default()
                    };
                    rust_window.window.dispatch_event(WindowEvent::internal(event));
                });
        }
        static int gesture_phase(Qt::GestureState state) {
            // 0=Started, 1=Moved, 2=Ended, 3=Cancelled
            switch (state) {
                case Qt::GestureStarted:   return 0;
                case Qt::GestureUpdated:   return 1;
                case Qt::GestureFinished:  return 2;
                case Qt::GestureCanceled:  return 3;
                default:                   return 3;
            }
        }

        bool event(QEvent *event) override {
            switch (event->type()) {
            case QEvent::MouseButtonPress:
            case QEvent::KeyPress:
            case QEvent::TouchBegin:
                g_receivedInputPress = true;
                break;
            default:
                break;
            }
            if (event->type() == QEvent::Gesture) {
                auto *ge = static_cast<QGestureEvent*>(event);
                if (auto *pinch = static_cast<QPinchGesture*>(ge->gesture(Qt::PinchGesture))) {
                    if (!rust_window) return true;

                    int phase = gesture_phase(pinch->state());

                    // scaleFactor() is the per-step multiplier (e.g. 1.02 = 2% growth
                    // since last event). totalScaleFactor() is the cumulative product.
                    // Subtract 1.0 to get an incremental delta matching winit semantics.
                    float scale_delta = pinch->scaleFactor() - 1.0f;

                    // rotationAngle() is cumulative; compute incremental delta.
                    float rotation_delta = pinch->rotationAngle() - pinch->lastRotationAngle();

                    // centerPoint() is in widget-local coordinates when delivered
                    // via QWidget::event() (not scene coordinates as the QGraphicsObject
                    // docs might suggest).
                    QPointF center = pinch->centerPoint();

                    rust!(Slint_pinchGesture [rust_window: *const QtWindow as "void*",
                            scale_delta: f32 as "float", rotation_delta: f32 as "float",
                            center: qttypes::QPointF as "QPointF",
                            phase: i32 as "int"] {
                        let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                        let position = LogicalPoint::new(center.x as _, center.y as _);
                        let phase = match phase {
                            0 => i_slint_core::input::TouchPhase::Started,
                            1 => i_slint_core::input::TouchPhase::Moved,
                            2 => i_slint_core::input::TouchPhase::Ended,
                            _ => i_slint_core::input::TouchPhase::Cancelled,
                        };
                        rust_window.mouse_event(BackendMouseEvent::PinchGesture {
                            position, delta: scale_delta, phase,
                        });
                        if rotation_delta != 0.0 || matches!(phase,
                            i_slint_core::input::TouchPhase::Started
                            | i_slint_core::input::TouchPhase::Ended
                            | i_slint_core::input::TouchPhase::Cancelled)
                        {
                            rust_window.mouse_event(BackendMouseEvent::RotationGesture {
                                position, delta: rotation_delta, phase,
                            });
                        }
                    });

                    ge->accept();
                    return true;
                }
            }
            return QWidget::event(event);
        }
    };

    QPainterPath to_painter_path(const QRectF &rect, qreal top_left_radius, qreal top_right_radius, qreal bottom_right_radius, qreal bottom_left_radius) {
        QPainterPath path;
        if (qFuzzyCompare(top_left_radius, top_right_radius) && qFuzzyCompare(top_left_radius, bottom_right_radius) && qFuzzyCompare(top_left_radius, bottom_left_radius)) {
            path.addRoundedRect(rect, top_left_radius, top_left_radius);
        } else {
            QSizeF half = rect.size() / 2.0;

            qreal tl_rx = qMin(top_left_radius, half.width());
            qreal tl_ry = qMin(top_left_radius, half.height());
            QRectF top_left(rect.left(), rect.top(), 2 * tl_rx, 2 * tl_ry);

            qreal tr_rx = qMin(top_right_radius, half.width());
            qreal tr_ry = qMin(top_right_radius, half.height());
            QRectF top_right(rect.right() - 2 * tr_rx, rect.top(), 2 * tr_rx, 2 * tr_ry);

            qreal br_rx = qMin(bottom_right_radius, half.width());
            qreal br_ry = qMin(bottom_right_radius, half.height());
            QRectF bottom_right(rect.right() - 2 * br_rx, rect.bottom() - 2 * br_ry, 2 * br_rx, 2 * br_ry);

            qreal bl_rx = qMin(bottom_left_radius, half.width());
            qreal bl_ry = qMin(bottom_left_radius, half.height());
            QRectF bottom_left(rect.left(), rect.bottom() - 2 * bl_ry, 2 * bl_rx, 2 * bl_ry);

            if (top_left.isNull()) {
                path.moveTo(rect.topLeft());
            } else {
                path.arcMoveTo(top_left, 180);
                path.arcTo(top_left, 180, -90);
            }
            if (top_right.isNull()) {
                path.lineTo(rect.topRight());
            } else {
                path.arcTo(top_right, 90, -90);
            }
            if (bottom_right.isNull()) {
                path.lineTo(rect.bottomRight());
            } else {
                path.arcTo(bottom_right, 0, -90);
            }
            if (bottom_left.isNull()) {
                path.lineTo(rect.bottomLeft());
            } else {
                path.arcTo(bottom_left, -90, -90);
            }
            path.closeSubpath();
        }
        return path;
    };
}}

cpp_class!(
    /// Wrapper around a pointer to a QPainter.
    // We can't use [`qttypes::QPainter`] because it is not sound <https://github.com/woboq/qmetaobject-rs/issues/267>
    pub unsafe struct QPainterPtr as "QPainterPtr"
);
impl QPainterPtr {
    pub fn restore(&mut self) {
        cpp!(unsafe [self as "QPainterPtr*"] {
            (*self)->restore();
        });
    }

    pub fn save(&mut self) {
        cpp!(unsafe [self as "QPainterPtr*"] {
            (*self)->save();
        });
    }
}

cpp_class! {pub unsafe struct QPainterPath as "QPainterPath"}

impl QPainterPath {
    /*
    pub fn reserve(&mut self, size: usize) {
        cpp! { unsafe [self as "QPainterPath*", size as "long long"] {
            self->reserve(size);
        }}
    }*/

    pub fn move_to(&mut self, to: qttypes::QPointF) {
        cpp! { unsafe [self as "QPainterPath*", to as "QPointF"] {
            self->moveTo(to);
        }}
    }
    pub fn line_to(&mut self, to: qttypes::QPointF) {
        cpp! { unsafe [self as "QPainterPath*", to as "QPointF"] {
            self->lineTo(to);
        }}
    }
    pub fn quad_to(&mut self, ctrl: qttypes::QPointF, to: qttypes::QPointF) {
        cpp! { unsafe [self as "QPainterPath*", ctrl as "QPointF", to as "QPointF"] {
            self->quadTo(ctrl, to);
        }}
    }
    pub fn cubic_to(
        &mut self,
        ctrl1: qttypes::QPointF,
        ctrl2: qttypes::QPointF,
        to: qttypes::QPointF,
    ) {
        cpp! { unsafe [self as "QPainterPath*", ctrl1 as "QPointF", ctrl2 as "QPointF", to as "QPointF"] {
            self->cubicTo(ctrl1, ctrl2, to);
        }}
    }

    pub fn close(&mut self) {
        cpp! { unsafe [self as "QPainterPath*"] {
            self->closeSubpath();
        }}
    }

    pub fn set_fill_rule(&mut self, rule: key_generated::Qt_FillRule) {
        cpp! { unsafe [self as "QPainterPath*", rule as "Qt::FillRule" ] {
            self->setFillRule(rule);
        }}
    }
}

fn into_qbrush(
    brush: i_slint_core::Brush,
    width: qttypes::qreal,
    height: qttypes::qreal,
) -> qttypes::QBrush {
    /// Mangle the position to work around the fact that Qt merge stop at equal position
    fn mangle_position(position: f32, idx: usize, count: usize) -> f32 {
        // Add or subtract a small amount to make sure each stop is different but still in [0..1].
        // It is possible that we swap stops that are both really really close to 0.54321+ε,
        // but that is really unlikely
        if position < 0.54321 + 67.8 * f32::EPSILON {
            position + f32::EPSILON * idx as f32
        } else {
            position - f32::EPSILON * (count - idx - 1) as f32
        }
    }
    match brush {
        i_slint_core::Brush::SolidColor(color) => {
            let color: u32 = color.as_argb_encoded();
            cpp!(unsafe [color as "QRgb"] -> qttypes::QBrush as "QBrush" {
                return QBrush(QColor::fromRgba(color));
            })
        }
        i_slint_core::Brush::LinearGradient(g) => {
            let (start, end) = i_slint_core::graphics::line_for_angle(
                g.angle(),
                [width as f32, height as f32].into(),
            );
            let p1 = qttypes::QPointF { x: start.x as _, y: start.y as _ };
            let p2 = qttypes::QPointF { x: end.x as _, y: end.y as _ };
            cpp_class!(unsafe struct QLinearGradient as "QLinearGradient");
            let mut qlg = cpp! {
                unsafe [p1 as "QPointF", p2 as "QPointF"] -> QLinearGradient as "QLinearGradient" {
                    QLinearGradient qlg(p1, p2);
                    return qlg;
                }
            };
            let count = g.stops().count();
            for (idx, s) in g.stops().enumerate() {
                let pos: f32 = mangle_position(s.position, idx, count);
                let color: u32 = s.color.as_argb_encoded();
                cpp! {unsafe [mut qlg as "QLinearGradient", pos as "float", color as "QRgb"] {
                    qlg.setColorAt(pos, QColor::fromRgba(color));
                }};
            }
            cpp! {unsafe [qlg as "QLinearGradient"] -> qttypes::QBrush as "QBrush" {
                return QBrush(qlg);
            }}
        }
        i_slint_core::Brush::RadialGradient(g) => {
            // QRadialGradient is circle-only, so scale a unit circle into the ellipse.
            cpp_class!(unsafe struct QRadialGradient as "QRadialGradient");
            let (cx, cy) = g.center_or_default(width as f32, height as f32);
            let (cx, cy) = (cx as qttypes::qreal, cy as qttypes::qreal);
            let (rx, ry) = g.radii_or_default(width as f32, height as f32);
            let (rx, ry) = (rx as qttypes::qreal, ry as qttypes::qreal);
            let mut qrg = cpp! {
                unsafe [] -> QRadialGradient as "QRadialGradient" {
                    QRadialGradient qrg(QPointF(0, 0), 1.0);
                    return qrg;
                }
            };
            let count = g.stops().count();
            for (idx, s) in g.stops().enumerate() {
                let pos: f32 = mangle_position(s.position, idx, count);
                let color: u32 = s.color.as_argb_encoded();
                cpp! {unsafe [mut qrg as "QRadialGradient", pos as "float", color as "QRgb"] {
                    qrg.setColorAt(pos, QColor::fromRgba(color));
                }};
            }
            cpp! {
                unsafe [qrg as "QRadialGradient", cx as "qreal", cy as "qreal", rx as "qreal", ry as "qreal"] -> qttypes::QBrush as "QBrush" {
                    QBrush b(qrg);
                    QTransform t;
                    t.translate(cx, cy);
                    t.scale(rx, ry);
                    b.setTransform(t);
                    return b;
                }
            }
        }
        i_slint_core::Brush::ConicGradient(g) => {
            cpp_class!(unsafe struct QConicalGradient as "QConicalGradient");
            // QConicalGradient uses angles where 0 degrees is at 3 o'clock (east)
            // We want gradient position 0 at 12 o'clock (north), so start at -90°
            let (cx, cy) = g.center_or_default(width as f32, height as f32);
            let (cx, cy) = (cx as qttypes::qreal, cy as qttypes::qreal);
            let mut qcg = cpp! {
                unsafe [cx as "qreal", cy as "qreal"] -> QConicalGradient as "QConicalGradient" {
                    QConicalGradient qcg(cx, cy, 90);
                    return qcg;
                }
            };
            let count = g.stops().count();
            for (idx, s) in g.stops().enumerate() {
                // Qt's conical gradient goes counter-clockwise, but Slint expects clockwise
                // So we need to invert the positions: Qt position = 1.0 - Slint position
                let pos: f32 = 1.0 - mangle_position(s.position, idx, count);
                let color: u32 = s.color.as_argb_encoded();
                cpp! {unsafe [mut qcg as "QConicalGradient", pos as "float", color as "QRgb"] {
                    qcg.setColorAt(pos, QColor::fromRgba(color));
                }};
            }
            cpp! {unsafe [qcg as "QConicalGradient"] -> qttypes::QBrush as "QBrush" {
                return QBrush(qcg);
            }}
        }
        _ => qttypes::QBrush::default(),
    }
}

fn from_qt_button(qt_button: u32) -> PointerEventButton {
    match qt_button {
        // https://doc.qt.io/qt-6/qt.html#MouseButton-enum
        1 => PointerEventButton::Left,
        2 => PointerEventButton::Right,
        4 => PointerEventButton::Middle,
        8 => PointerEventButton::Back,
        16 => PointerEventButton::Forward,
        _ => PointerEventButton::Other,
    }
}

fn qt_drop_action_to_slint(qt_action: u32) -> DragAction {
    match qt_action {
        key_generated::Qt_DropAction_CopyAction => DragAction::Copy,
        // Qt's TargetMoveAction is a Move variant on internal moves.
        key_generated::Qt_DropAction_MoveAction | key_generated::Qt_DropAction_TargetMoveAction => {
            DragAction::Move
        }
        key_generated::Qt_DropAction_LinkAction => DragAction::Link,
        _ => DragAction::None,
    }
}

fn slint_drag_action_to_qt(action: DragAction) -> u32 {
    match action {
        DragAction::Copy => key_generated::Qt_DropAction_CopyAction,
        DragAction::Move => key_generated::Qt_DropAction_MoveAction,
        DragAction::Link => key_generated::Qt_DropAction_LinkAction,
        _ => key_generated::Qt_DropAction_IgnoreAction,
    }
}

/// Given a position offset and an object of a given type that has x,y,width,height properties,
/// create a QRectF that fits it.
macro_rules! check_geometry {
    ($size:expr) => {{
        let size = $size;
        if size.width < 1. || size.height < 1. {
            return Default::default();
        };
        qttypes::QRectF { x: 0., y: 0., width: size.width as _, height: size.height as _ }
    }};
}

struct QtItemRenderer<'a> {
    painter: QPainterPtr,
    cache: &'a ItemCache<ItemPixmap>,
    text_layout_cache: &'a sharedparley::TextLayoutCache,
    window: &'a i_slint_core::api::Window,
    metrics: RenderingMetrics,
}

impl ItemRenderer for QtItemRenderer<'_> {
    fn draw_rectangle(
        &mut self,
        rect_: Pin<&dyn RenderRectangle>,
        _: &ItemRc,
        size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        let rect: qttypes::QRectF = check_geometry!(size);
        let brush: qttypes::QBrush = into_qbrush(rect_.background(), rect.width, rect.height);
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "QPainterPtr*", brush as "QBrush", rect as "QRectF"] {
            (*painter)->fillRect(rect, brush);
        }}
    }

    fn draw_border_rectangle(
        &mut self,
        rect: Pin<&dyn RenderBorderRectangle>,
        _: &ItemRc,
        size: LogicalSize,
        _: &CachedRenderingData,
    ) {
        Self::draw_rectangle_impl(
            &mut self.painter,
            check_geometry!(size),
            rect.background(),
            rect.border_color(),
            rect.border_width().get(),
            rect.border_radius(),
        );
    }

    fn draw_window_background(
        &mut self,
        _rect: Pin<&dyn RenderRectangle>,
        _self_rc: &ItemRc,
        _size: LogicalSize,
        _cache: &CachedRenderingData,
    ) {
        // Background is applied via WindowProperties::background()
    }

    fn draw_image(
        &mut self,
        image: Pin<&dyn RenderImage>,
        item_rc: &ItemRc,
        size: LogicalSize,
        _: &CachedRenderingData,
    ) {
        self.save_state();
        self.pixel_align_origin();
        self.draw_image_impl(item_rc, size, image);
        self.restore_state();
    }

    fn draw_text(
        &mut self,
        text: Pin<&dyn RenderText>,
        self_rc: &ItemRc,
        size: LogicalSize,
        _: &CachedRenderingData,
    ) {
        self.save_state();
        self.pixel_align_origin();
        sharedparley::draw_text(self, text, Some(self_rc), size, Some(self.text_layout_cache));
        self.restore_state();
    }

    fn draw_text_input(
        &mut self,
        text_input: Pin<&items::TextInput>,
        self_rc: &ItemRc,
        size: LogicalSize,
    ) {
        self.save_state();
        self.pixel_align_origin();
        sharedparley::draw_text_input(self, text_input, self_rc, size, self.text_layout_cache);
        self.restore_state();
    }

    fn draw_path(&mut self, path: Pin<&items::Path>, item_rc: &ItemRc, size: LogicalSize) {
        let (offset, path_events) = match path.fitted_path_events(item_rc) {
            Some(offset_and_events) => offset_and_events,
            None => return,
        };
        let rect: qttypes::QRectF = check_geometry!(size);
        let fill_brush: qttypes::QBrush = into_qbrush(path.fill(), rect.width, rect.height);
        let stroke_brush: qttypes::QBrush = into_qbrush(path.stroke(), rect.width, rect.height);
        let stroke_width: f32 = path.stroke_width().get();
        let stroke_pen_cap_style: i32 = match path.stroke_line_cap() {
            LineCap::Butt => 0x00,
            LineCap::Round => 0x20,
            LineCap::Square => 0x10,
            _ => 0x00,
        };
        let stroke_pen_join_style: i32 = match path.stroke_line_join() {
            LineJoin::Miter => 0x00,
            LineJoin::Round => 0x80,
            LineJoin::Bevel => 0x40,
            _ => 0x00,
        };
        let stroke_miter_limit = path.stroke_miter_limit();

        let stroke_dash_array = path.stroke_dash_array();
        let stroke_dash_array_ptr = stroke_dash_array.as_ptr();
        let stroke_dash_array_len = stroke_dash_array.len();
        let stroke_dash_offset = path.stroke_dash_offset().get();

        let pos = qttypes::QPoint { x: offset.x as _, y: offset.y as _ };
        let mut painter_path = QPainterPath::default();

        painter_path.set_fill_rule(match path.fill_rule() {
            FillRule::Evenodd => key_generated::Qt_FillRule_OddEvenFill,
            FillRule::Nonzero | _ => key_generated::Qt_FillRule_WindingFill,
        });

        for x in path_events.iter() {
            fn to_qpointf(p: Point) -> qttypes::QPointF {
                qttypes::QPointF { x: p.x as _, y: p.y as _ }
            }
            match x {
                lyon_path::Event::Begin { at } => {
                    painter_path.move_to(to_qpointf(at));
                }
                lyon_path::Event::Line { from: _, to } => {
                    painter_path.line_to(to_qpointf(to));
                }
                lyon_path::Event::Quadratic { from: _, ctrl, to } => {
                    painter_path.quad_to(to_qpointf(ctrl), to_qpointf(to));
                }

                lyon_path::Event::Cubic { from: _, ctrl1, ctrl2, to } => {
                    painter_path.cubic_to(to_qpointf(ctrl1), to_qpointf(ctrl2), to_qpointf(to));
                }
                lyon_path::Event::End { last: _, first: _, close } => {
                    // FIXME: are we supposed to do something with last and first?
                    if close {
                        painter_path.close()
                    }
                }
            }
        }

        let anti_alias: bool = path.anti_alias();

        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [
                painter as "QPainterPtr*",
                pos as "QPoint",
                mut painter_path as "QPainterPath",
                fill_brush as "QBrush",
                stroke_brush as "QBrush",
                stroke_width as "float",
                stroke_pen_cap_style as "int",
                stroke_pen_join_style as "int",
                stroke_miter_limit as "float",
                anti_alias as "bool",
                stroke_dash_array_ptr as "const float *",
                stroke_dash_array_len as "size_t",
                stroke_dash_offset as "float"] {
            (*painter)->save();
            auto cleanup = qScopeGuard([&] { (*painter)->restore(); });
            (*painter)->translate(pos);
            if (stroke_width > 0) {
                QPen pen(stroke_brush, stroke_width, Qt::SolidLine, Qt::PenCapStyle(stroke_pen_cap_style), Qt::PenJoinStyle(stroke_pen_join_style));
                pen.setMiterLimit(static_cast<qreal>(stroke_miter_limit));
                if (stroke_dash_array_len > 0) {
                    QVector<qreal> dash_array;
                    dash_array.reserve(stroke_dash_array_len);
                    for (size_t i = 0; i < stroke_dash_array_len; i++) {
                        dash_array.push_back(stroke_dash_array_ptr[i] / stroke_width + 0.0001);
                    }
                    pen.setDashPattern(dash_array);
                    pen.setDashOffset(stroke_dash_offset / stroke_width);
                }
                (*painter)->setPen(pen);
            } else {
                (*painter)->setPen(Qt::NoPen);
            }
            (*painter)->setBrush(fill_brush);
            (*painter)->setRenderHint(QPainter::Antialiasing, anti_alias);
            (*painter)->drawPath(painter_path);
        }}
    }

    fn draw_box_shadow(
        &mut self,
        box_shadow: Pin<&items::BoxShadow>,
        item_rc: &ItemRc,
        _size: LogicalSize,
    ) {
        let pixmap = self.cache.get_or_update_cache_entry( item_rc, || ItemPixmap::from({
                let shadow_rect = check_geometry!(item_rc.geometry().size);

                let source_size = qttypes::QSize {
                    width: shadow_rect.width.ceil() as _,
                    height: shadow_rect.height.ceil() as _,
                };

                let mut source_image =
                    qttypes::QImage::new(source_size, qttypes::ImageFormat::ARGB32_Premultiplied);
                source_image.fill(qttypes::QColor::from_rgba_f(0., 0., 0., 0.));

                let img = &mut source_image;
                let mut painter_ = cpp!(unsafe [img as "QImage*"] -> QPainterPtr as "QPainterPtr" {
                    return std::make_unique<QPainter>(img);
                });

                let (background, border_color, border_width) = if box_shadow.inset() {
                    (Brush::SolidColor(Color::from_rgb_u8(0, 0, 0)), Brush::default(), 0.)
                } else {
                    (box_shadow.background(), box_shadow.border_color(), box_shadow.border_width().get())
                };
                Self::draw_rectangle_impl(
                    &mut painter_,
                    qttypes::QRectF { x: 0., y: 0., width: shadow_rect.width, height: shadow_rect.height },
                    background,
                    border_color,
                    border_width,
                    box_shadow.logical_border_radius(),
                );
                let color = box_shadow.color().as_argb_encoded();
                let painter = &mut painter_;
                cpp! { unsafe [painter as "QPainterPtr*", img as "QImage*", color as "uint32_t"] {
                    (*painter)->setCompositionMode(QPainter::CompositionMode_SourceIn);
                    (*painter)->fillRect(img->rect(), QColor::fromRgba(color));
                }}

                drop(painter_);

                let blur_radius = box_shadow.blur().get();

                if blur_radius > 0. {
                    cpp! {
                    unsafe[img as "QImage*", blur_radius as "float"] -> qttypes::QPixmap as "QPixmap" {
                        QGraphicsScene scene;
                        auto pixmap_item = scene.addPixmap(QPixmap::fromImage(*img));

                        auto blur_effect = new QGraphicsBlurEffect;
                        blur_effect->setBlurRadius(blur_radius);
                        blur_effect->setBlurHints(QGraphicsBlurEffect::QualityHint);

                        // takes ownership of the effect and registers the item with
                        // the effect as source.
                        pixmap_item->setGraphicsEffect(blur_effect);

                        QImage blurred_scene(img->width() + 2 * blur_radius, img->height() + 2 * blur_radius, QImage::Format_ARGB32_Premultiplied);
                        blurred_scene.fill(Qt::transparent);

                        QPainter p(&blurred_scene);
                        scene.render(&p,
                            QRectF(0, 0, blurred_scene.width(), blurred_scene.height()),
                            QRectF(-blur_radius, -blur_radius, blurred_scene.width(), blurred_scene.height()));
                        p.end();

                        return QPixmap::fromImage(blurred_scene);
                    }}
                } else {
                    cpp! { unsafe[img as "QImage*"] -> qttypes::QPixmap as "QPixmap" {
                        return QPixmap::fromImage(*img);
                    }}
                }
            }));
        let pixmap = qttypes::QPixmap::clone(&pixmap);

        let blur_radius = box_shadow.blur();

        let shadow_offset = qttypes::QPointF {
            x: (box_shadow.offset_x() - blur_radius).get() as f64,
            y: (box_shadow.offset_y() - blur_radius).get() as f64,
        };

        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [
                painter as "QPainterPtr*",
                shadow_offset as "QPointF",
                pixmap as "QPixmap"
            ] {
            (*painter)->drawPixmap(shadow_offset, pixmap);
        }}
    }

    fn visit_opacity(
        &mut self,
        opacity_item: Pin<&Opacity>,
        item_rc: &ItemRc,
        _size: LogicalSize,
    ) -> RenderingResult {
        let opacity = opacity_item.opacity();
        if Opacity::need_layer(item_rc, opacity) {
            self.render_and_blend_layer(opacity, item_rc)
        } else {
            self.apply_opacity(opacity);
            self.cache.release(item_rc);
            RenderingResult::ContinueRenderingChildren
        }
    }

    fn visit_layer(
        &mut self,
        layer_item: Pin<&Layer>,
        self_rc: &ItemRc,
        _size: LogicalSize,
    ) -> RenderingResult {
        if layer_item.cache_rendering_hint() {
            self.render_and_blend_layer(1.0, self_rc)
        } else {
            RenderingResult::ContinueRenderingChildren
        }
    }

    fn combine_clip(&mut self, rect: LogicalRect, radius: LogicalBorderRadius) -> bool {
        let clip_rect = qttypes::QRectF {
            x: rect.min_x() as _,
            y: rect.min_y() as _,
            width: rect.width() as _,
            height: rect.height() as _,
        };
        let painter: &mut QPainterPtr = &mut self.painter;
        let top_left_radius = radius.top_left;
        let top_right_radius = radius.top_right;
        let bottom_left_radius = radius.bottom_left;
        let bottom_right_radius = radius.bottom_right;
        cpp! { unsafe [
                painter as "QPainterPtr*",
                clip_rect as "QRectF",
                top_left_radius as "float",
                top_right_radius as "float",
                bottom_right_radius as "float",
                bottom_left_radius as "float"] -> bool as "bool" {
            if (top_left_radius <= 0 && top_right_radius <= 0 && bottom_right_radius <= 0 && bottom_left_radius <= 0) {
                (*painter)->setClipRect(clip_rect, Qt::IntersectClip);
            } else {
                QPainterPath path = to_painter_path(clip_rect, top_left_radius, top_right_radius, bottom_right_radius, bottom_left_radius);
                (*painter)->setClipPath(path, Qt::IntersectClip);
            }
            return !(*painter)->clipBoundingRect().isEmpty();
        }}
    }

    fn get_current_clip(&self) -> LogicalRect {
        let painter: &QPainterPtr = &self.painter;
        let res = cpp! { unsafe [painter as "const QPainterPtr*" ] -> qttypes::QRectF as "QRectF" {
            return (*painter)->clipBoundingRect();
        }};
        LogicalRect::new(
            LogicalPoint::new(res.x as _, res.y as _),
            LogicalSize::new(res.width as _, res.height as _),
        )
    }

    fn save_state(&mut self) {
        // Don't add any additional calls here without adjusting `save_state_and_pixel_align_origin()`.
        self.painter.save()
    }

    fn restore_state(&mut self) {
        self.painter.restore()
    }

    fn scale_factor(&self) -> ScaleFactor {
        ScaleFactor::new(1.)
        /* cpp! { unsafe [painter as "QPainterPtr*"] -> f32 as "float" {
            return (*painter)->paintEngine()->paintDevice()->devicePixelRatioF();
        }} */
    }

    fn draw_cached_pixmap(
        &mut self,
        _item_rc: &ItemRc,
        update_fn: &dyn Fn(&mut dyn FnMut(u32, u32, &[u8])),
    ) {
        update_fn(&mut |width: u32, height: u32, data: &[u8]| {
            let data = data.as_ptr();
            let painter: &mut QPainterPtr = &mut self.painter;
            cpp! { unsafe [painter as "QPainterPtr*",  width as "int", height as "int", data as "const unsigned char *"] {
                QImage img(data, width, height, width * 4, QImage::Format_RGBA8888_Premultiplied);
                (*painter)->drawImage(QPoint(), img);
            }}
        })
    }

    fn draw_string(&mut self, string: &str, color: Color) {
        sharedparley::draw_text(
            self,
            std::pin::pin!((SharedString::from(string), Brush::from(color))),
            None,
            logical_size_from_api(self.window.size().to_logical(self.scale_factor().get())),
            None,
        );
    }

    fn draw_image_direct(&mut self, image: i_slint_core::graphics::Image) {
        let source_size = image.size();
        if source_size.is_empty() {
            return;
        }
        let scale_factor = self.scale_factor();
        let target_size = LogicalSize::from_untyped(source_size.cast()) * scale_factor;
        let image_inner: &ImageInner = (&image).into();
        // Rasterize scalable sources at scale_factor so SVGs are crisp on high-DPI displays
        // (matches femtovg/skia draw_image_direct).
        let pixmap_size = image_inner.is_svg().then(|| target_size.cast());
        let Some(pixmap) = image_to_pixmap(image_inner, pixmap_size) else { return };

        let pixmap_size = pixmap.size();
        let source_rect = qttypes::QRectF {
            x: 0.,
            y: 0.,
            width: pixmap_size.width as _,
            height: pixmap_size.height as _,
        };
        let dest_rect = qttypes::QRectF {
            x: 0.,
            y: 0.,
            width: target_size.width as _,
            height: target_size.height as _,
        };
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [
                painter as "QPainterPtr*",
                pixmap as "QPixmap",
                source_rect as "QRectF",
                dest_rect as "QRectF"] {
            (*painter)->save();
            (*painter)->setRenderHint(QPainter::SmoothPixmapTransform, true);
            (*painter)->drawPixmap(dest_rect, pixmap, source_rect);
            (*painter)->restore();
        }};
    }

    fn window(&self) -> &i_slint_core::window::WindowInner {
        i_slint_core::window::WindowInner::from_pub(self.window)
    }

    fn as_any(&mut self) -> Option<&mut dyn std::any::Any> {
        Some(&mut self.painter)
    }

    fn translate(&mut self, distance: LogicalVector) {
        let x: f32 = distance.x;
        let y: f32 = distance.y;
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "QPainterPtr*", x as "float", y as "float"] {
            (*painter)->translate(x, y);
        }}
    }

    fn rotate(&mut self, angle_in_degrees: f32) {
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "QPainterPtr*", angle_in_degrees as "float"] {
            (*painter)->rotate(angle_in_degrees);
        }}
    }

    fn scale(&mut self, x_factor: f32, y_factor: f32) {
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "QPainterPtr*", x_factor as "float", y_factor as "float"] {
            (*painter)->scale(x_factor, y_factor);
        }}
    }

    fn apply_opacity(&mut self, opacity: f32) {
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "QPainterPtr*", opacity as "float"] {
            (*painter)->setOpacity((*painter)->opacity() * opacity);
        }}
    }

    fn global_alpha_transparent(&self) -> bool {
        let painter: &QPainterPtr = &self.painter;
        cpp! { unsafe [painter as "const QPainterPtr*"] -> bool as "bool" {
            return (*painter)->opacity() == 0;
        }}
    }
}

#[derive(Clone)]
pub enum GlyphBrush {
    Fill(qttypes::QBrush),
    Stroke(qttypes::QPen),
}

impl GlyphRenderer for QtItemRenderer<'_> {
    type PlatformBrush = GlyphBrush;

    fn platform_text_fill_brush(
        &mut self,
        brush: i_slint_core::Brush,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush> {
        Some(GlyphBrush::Fill(into_qbrush(brush, size.width as _, size.height as _)))
    }

    fn platform_brush_for_color(
        &mut self,
        color: &i_slint_core::Color,
    ) -> Option<Self::PlatformBrush> {
        let color: u32 = color.as_argb_encoded();
        Some(GlyphBrush::Fill(cpp!(unsafe [color as "QRgb"] -> qttypes::QBrush as "QBrush" {
            return QBrush(QColor::fromRgba(color));
        })))
    }

    fn platform_text_stroke_brush(
        &mut self,
        brush: i_slint_core::Brush,
        physical_stroke_width: f32,
        size: LogicalSize,
    ) -> Option<Self::PlatformBrush> {
        let brush = into_qbrush(brush, size.width as _, size.height as _);
        Some(GlyphBrush::Stroke(
            cpp!(unsafe [brush as "QBrush", physical_stroke_width as "float"] -> qttypes::QPen as "QPen" {
                QPen pen(brush, physical_stroke_width);
                pen.setJoinStyle(Qt::MiterJoin);
                return pen;
            }),
        ))
    }

    fn draw_glyph_run(
        &mut self,
        font: &sharedparley::parley::FontData,
        font_size: sharedparley::PhysicalLength,
        _normalized_coords: &[i16],
        synthesis: &fontique::Synthesis,
        brush: Self::PlatformBrush,
        y_offset: sharedparley::PhysicalLength,
        _baseline: sharedparley::PhysicalLength,
        glyphs_it: &mut dyn Iterator<Item = sharedparley::parley::layout::Glyph>,
    ) {
        let stroke = matches!(brush, GlyphBrush::Stroke(_));
        if COLOR_BITMAP_GLYPHS.with(|glyphs| {
            glyphs.borrow_mut().draw(
                &mut self.painter,
                font,
                font_size,
                y_offset,
                stroke,
                glyphs_it,
            )
        }) {
            return;
        }

        let Some(mut raw_font) = FONT_CACHE.with(|cache| {
            cache.borrow_mut().font_with_variations(font, font_size.get(), synthesis)
        }) else {
            return;
        };

        raw_font.set_pixel_size(font_size.get());

        let (glyph_indices, positions): (Vec<u32>, Vec<qttypes::QPointF>) = glyphs_it
            .into_iter()
            .map(|g| {
                (g.id, qttypes::QPointF { x: g.x as f64, y: g.y as f64 + y_offset.get() as f64 })
            })
            .unzip();

        let glyph_indices_ptr = glyph_indices.as_ptr();
        let glyph_positions_ptr = positions.as_ptr();
        let size: u32 = glyph_indices.len() as u32;
        if size == 0 {
            return;
        }

        let painter: &mut QPainterPtr = &mut self.painter;

        match brush {
            GlyphBrush::Fill(qt_brush) => {
                cpp! { unsafe [painter as "QPainterPtr*", glyph_indices_ptr as "const quint32 *", glyph_positions_ptr as "const QPointF *", size as "int", raw_font as "QRawFont", qt_brush as "QBrush"] {
                    // drawGlyphRun uses QPen to fill glyphs

                    #ifndef QT_MAX_CACHED_GLYPH_SIZE
                    constexpr int QT_MAX_CACHED_GLYPH_SIZE = 64;
                    #endif
                    auto pixelSize = raw_font.pixelSize();
                    // Same formula as in https://github.com/qt/qtbase/blob/cd94dd0424aff272dc1fdc061fe605d32897298e/src/gui/text/freetype/qfontengine_ft.cpp#L2261
                    if (pixelSize * pixelSize * (*painter)->deviceTransform().determinant() >= QT_MAX_CACHED_GLYPH_SIZE * QT_MAX_CACHED_GLYPH_SIZE) {
                        // Workaround a Qt bug to resolve https://github.com/slint-ui/slint/issues/10568
                        // There is a bug in Qt in which drawGlyphRun is not drawing correctly bigger fonts

                        (*painter)->setBrush(qt_brush);
                        QPainterPath path;
                        for (int i = 0; i < size; i++) {
                            QPainterPath glyphPath = raw_font.pathForGlyph(glyph_indices_ptr[i]);
                            glyphPath.translate(glyph_positions_ptr[i]);
                            path.addPath(glyphPath);
                        }
                        (*painter)->drawPath(path);
                        return;
                    }

                    (*painter)->setPen(QPen(qt_brush, 1));
                    (*painter)->setBrush(Qt::NoBrush);

                    QGlyphRun glyphRun;
                    glyphRun.setRawFont(raw_font);
                    glyphRun.setRawData(glyph_indices_ptr, glyph_positions_ptr, size);
                    (*painter)->drawGlyphRun(QPointF(0, 0), glyphRun);
                }}
            }
            GlyphBrush::Stroke(qt_pen) => {
                cpp! { unsafe [painter as "QPainterPtr*", glyph_indices_ptr as "const quint32 *", glyph_positions_ptr as "const QPointF *", size as "int", raw_font as "QRawFont", qt_pen as "QPen"] {
                    (*painter)->setPen(qt_pen);
                    (*painter)->setBrush(Qt::NoBrush);

                    QPainterPath path;
                    for (int i = 0; i < size; i++) {
                        QPainterPath glyphPath = raw_font.pathForGlyph(glyph_indices_ptr[i]);
                        glyphPath.translate(glyph_positions_ptr[i]);
                        path.addPath(glyphPath);
                    }
                    (*painter)->drawPath(path);
                }}
            }
        }
    }

    fn fill_rectangle(
        &mut self,
        physical_rect: sharedparley::PhysicalRect,
        brush: GlyphBrush,
        radius: sharedparley::PhysicalLength,
        border: Option<sharedparley::RectangleBorder<GlyphBrush>>,
    ) {
        let qt_brush = match brush {
            GlyphBrush::Fill(qt_brush) => qt_brush,
            _ => return,
        };

        let rect = qttypes::QRectF {
            x: physical_rect.min_x() as _,
            y: physical_rect.min_y() as _,
            width: physical_rect.width() as _,
            height: physical_rect.height() as _,
        };
        let painter: &mut QPainterPtr = &mut self.painter;

        let (border_brush, border_width) = match border {
            Some(sharedparley::RectangleBorder { brush: GlyphBrush::Fill(b), width })
                if width.get() > 0.0 =>
            {
                (b, width.get() as f64)
            }
            _ => (qttypes::QBrush::default(), 0.0_f64),
        };
        let radius = radius.get() as f64;

        cpp! { unsafe [
            painter as "QPainterPtr*",
            qt_brush as "QBrush",
            rect as "QRectF",
            radius as "double",
            border_brush as "QBrush",
            border_width as "double"
        ] {
            if (border_width > 0.0) {
                (*painter)->save();
                (*painter)->setRenderHint(QPainter::Antialiasing, true);
                (*painter)->setBrush(qt_brush);
                QPen pen(border_brush, border_width);
                pen.setJoinStyle(Qt::MiterJoin);
                (*painter)->setPen(pen);
                if (radius > 0.0) {
                    (*painter)->drawRoundedRect(rect, radius, radius);
                } else {
                    (*painter)->drawRect(rect);
                }
                (*painter)->restore();
            } else if (radius > 0.0) {
                (*painter)->save();
                (*painter)->setRenderHint(QPainter::Antialiasing, true);
                (*painter)->setBrush(qt_brush);
                (*painter)->setPen(Qt::NoPen);
                (*painter)->drawRoundedRect(rect, radius, radius);
                (*painter)->restore();
            } else {
                (*painter)->fillRect(rect, qt_brush);
            }
        }}
    }
}

cpp_class! {pub unsafe struct QRawFont as "QRawFont"}

impl QRawFont {
    pub fn load_from_data(&mut self, data: &[u8], pixel_size: f32) {
        let font_data = qttypes::QByteArray::from(data);
        cpp! { unsafe [ self as "QRawFont*", font_data as "QByteArray", pixel_size as "float"] {
            // https://github.com/slint-ui/slint/issues/9831: Disable hinting, as it can cause bad positioned glyphs
            self->loadFromData(font_data, pixel_size, QFont::PreferNoHinting);
        }}
    }

    pub fn set_pixel_size(&mut self, pixel_size: f32) {
        cpp! { unsafe [ self as "QRawFont*", pixel_size as "float"] {
            self->setPixelSize(pixel_size);
        }}
    }

    pub fn is_valid(&self) -> bool {
        cpp! { unsafe [ self as "const QRawFont*"] -> bool as "bool" {
            return self->isValid();
        }}
    }

    /// Whether the font has variation axes (an `fvar` table): a variable font.
    pub fn is_variable(&self) -> bool {
        cpp! { unsafe [ self as "const QRawFont*"] -> bool as "bool" {
            return !self->fontTable("fvar").isEmpty();
        }}
    }

    /// The weight of the face Qt loaded, in QFont::Weight units.
    #[cfg(test)]
    pub fn weight(&self) -> i32 {
        cpp! { unsafe [ self as "const QRawFont*"] -> i32 as "int" {
            return self->weight();
        }}
    }

    /// The style name of the face Qt loaded ("Regular", "Thin", …).
    #[cfg(test)]
    pub fn style_name(&self) -> String {
        let name = cpp! { unsafe [ self as "const QRawFont*"] -> qttypes::QString as "QString" {
            return self->styleName();
        }};
        name.to_string()
    }
}

/// Register font data with QFontDatabase and return the registration id.
/// Returns -1 on failure.
fn register_font_with_database(data: &[u8]) -> i32 {
    let font_data = qttypes::QByteArray::from(data);
    cpp! { unsafe [font_data as "QByteArray"] -> i32 as "int" {
        return QFontDatabase::addApplicationFontFromData(font_data);
    }}
}

/// Get the family name for a registered font. Returns empty string on failure.
fn font_family_for_registration(id: i32) -> String {
    let qstring = cpp! { unsafe [id as "int"] -> qttypes::QString as "QString" {
        auto families = QFontDatabase::applicationFontFamilies(id);
        if (families.isEmpty()) return QString();
        return families.first();
    }};
    qstring.to_string()
}

/// Create a QRawFont with variable font axes applied via QFont (Qt 6.7+).
/// `tags` and `values` are parallel arrays of OpenType axis tags (as big-endian u32) and
/// design-space values. Returns a default (invalid) QRawFont if Qt < 6.7 or on failure.
fn raw_font_with_variations(
    family: &str,
    pixel_size: f32,
    tags: &[u32],
    values: &[f32],
) -> QRawFont {
    let family = qttypes::QString::from(family);
    let tags_ptr = tags.as_ptr();
    let values_ptr = values.as_ptr();
    let count: i32 = tags.len() as i32;
    cpp! { unsafe [family as "QString", pixel_size as "float",
                   tags_ptr as "const quint32*", values_ptr as "const float*",
                   count as "int"] -> QRawFont as "QRawFont" {
        #if QT_VERSION >= QT_VERSION_CHECK(6, 7, 0)
        QFont font(family, -1);
        font.setPixelSize(pixel_size);
        font.setHintingPreference(QFont::PreferNoHinting);
        for (int i = 0; i < count; i++) {
            auto tag = QFont::Tag::fromValue(tags_ptr[i]);
            if (tag)
                font.setVariableAxis(*tag, values_ptr[i]);
        }
        return QRawFont::fromFont(font);
        #else
        Q_UNUSED(family); Q_UNUSED(pixel_size);
        Q_UNUSED(tags_ptr); Q_UNUSED(values_ptr); Q_UNUSED(count);
        return QRawFont();
        #endif
    }}
}

#[derive(Default)]
pub struct FontCache {
    /// Fonts are indexed by unique blob id (atomically incremented in fontique) and the font collection index.
    fonts: HashMap<(HashedBlob, u32), Option<QRawFont>>,
    /// Variable fonts at their default instance, which Qt gives only through the font database
    /// (see [`Self::default_instance`]). Same key as `fonts`.
    default_instances: HashMap<(HashedBlob, u32), Option<QRawFont>>,
    /// Font registration ids for QFontDatabase, keyed by blob.
    /// Used for variable font support via QFont (Qt 6.7+).
    registrations: HashMap<HashedBlob, (i32, String)>,
}

impl FontCache {
    pub fn font(&mut self, font: &parley::FontData) -> Option<QRawFont> {
        self.fonts
            .entry((font.data.clone().into(), font.index))
            .or_insert_with(move || {
                let mut raw_font = QRawFont::default();
                raw_font.load_from_data(font.data.as_ref(), 12.0);
                if raw_font.is_valid() { Some(raw_font) } else { None }
            })
            .clone()
    }

    /// The font as Qt loads it from its bytes or, for a variable font, its default instance.
    ///
    /// `QRawFont::loadFromData` is the wrong way to get a variable font at its defaults: since
    /// Qt 6.7, `QFreeTypeFontDatabase::fontEngine(const QByteArray &, …)` calls
    /// `QFontEngineFT::create(…, int instanceIndex = 0)`, and `QFreetypeFace::getFace` treats
    /// any instance index of 0 or more as a named instance to select
    /// (`FT_Set_Named_Instance(face, instanceIndex + 1)`). The raw font is thus the font's
    /// *first* named instance, which for a family listed from thin to black is the thinnest
    /// weight. A font registered with `QFontDatabase` and resolved through `QFont` has no such
    /// index and comes out at its default instance, so that is the route for variable fonts;
    /// `raw_font_with_variations` with no axes does exactly that.
    fn default_instance(&mut self, font: &parley::FontData, pixel_size: f32) -> Option<QRawFont> {
        let key = (font.data.clone().into(), font.index);
        if let Some(cached) = self.default_instances.get(&key) {
            return cached.clone();
        }
        let instance = match self.font(font) {
            Some(raw_font) if raw_font.is_variable() => self
                .ensure_registered(font)
                .map(|family| raw_font_with_variations(&family, pixel_size, &[], &[]))
                .filter(QRawFont::is_valid)
                // Qt before 6.7 has no named instances: the raw font is already the default.
                .or(Some(raw_font)),
            static_or_none => static_or_none,
        };
        self.default_instances.insert(key, instance.clone());
        instance
    }

    /// Get or create a QFontDatabase registration for the given font data.
    /// Returns the family name if registration succeeded.
    fn ensure_registered(&mut self, font: &parley::FontData) -> Option<String> {
        let blob_key: HashedBlob = font.data.clone().into();
        if let Some((_id, family)) = self.registrations.get(&blob_key) {
            if !family.is_empty() {
                return Some(family.clone());
            }
            return None;
        }
        let id = register_font_with_database(font.data.as_ref());
        let family = if id >= 0 { font_family_for_registration(id) } else { String::new() };
        let result = if !family.is_empty() { Some(family.clone()) } else { None };
        self.registrations.insert(blob_key, (id, family));
        result
    }

    /// Create a QRawFont with variable font axes applied.
    /// Falls back to the base font if Qt < 6.7 or registration fails.
    pub fn font_with_variations(
        &mut self,
        font: &parley::FontData,
        pixel_size: f32,
        synthesis: &fontique::Synthesis,
    ) -> Option<QRawFont> {
        let mut variation_settings = synthesis.variation_settings().peekable();
        if variation_settings.peek().is_none() {
            return self.default_instance(font, pixel_size);
        }
        let family = self.ensure_registered(font)?;
        let (tags, values): (Vec<u32>, Vec<f32>) = variation_settings
            .map(|(tag, value)| (u32::from_be_bytes(tag.to_bytes()), value))
            .unzip();
        let raw_font = raw_font_with_variations(&family, pixel_size, &tags, &values);
        if raw_font.is_valid() { Some(raw_font) } else { self.font(font) }
    }
}

thread_local! {
    pub static FONT_CACHE: RefCell<FontCache> = RefCell::new(Default::default())
}

/// Glyphs of fonts that draw them as color bitmaps, as emoji fonts do (`CBDT`, `sbix`): rendered
/// with swash and drawn as images, not with a QRawFont. Qt's FreeType engine (6.4 at least, not
/// 6.8) sizes a glyph's buffer for the QRawFont's pixel size and copies the font's bitmap strike
/// into it (`QFontEngineFT::loadGlyph`), past its end.
#[derive(Default)]
struct ColorBitmapGlyphs {
    context: swash::scale::ScaleContext,
    /// Whether a font is one, by the font's blob id and index.
    fonts: HashMap<(u64, u32), bool>,
    glyphs: HashMap<ColorBitmapGlyphKey, Option<ColorBitmapGlyph>>,
}

/// A font, a glyph, and the bits of the font size.
type ColorBitmapGlyphKey = (u64, u32, u16, u32);

struct ColorBitmapGlyph {
    pixmap: qttypes::QPixmap,
    left: i32,
    top: i32,
}

thread_local! {
    static COLOR_BITMAP_GLYPHS: RefCell<ColorBitmapGlyphs> = RefCell::new(Default::default())
}

impl ColorBitmapGlyphs {
    /// Glyphs kept before the cache starts over. A glyph is about 100 KiB at the strike's size.
    const MAX_GLYPHS: usize = 256;

    /// Draws `glyphs` if `font` is a color bitmap font, and says whether it is. Their stroke
    /// draws nothing: the fill draws each glyph once.
    fn draw(
        &mut self,
        painter: &mut QPainterPtr,
        font: &parley::FontData,
        font_size: sharedparley::PhysicalLength,
        y_offset: sharedparley::PhysicalLength,
        stroke: bool,
        glyphs: &mut dyn Iterator<Item = parley::layout::Glyph>,
    ) -> bool {
        let font_id = [font.data.id(), font.index as u64];
        let font_ref = || swash::FontRef::from_index(font.data.as_ref(), font.index as usize);
        let is_color = *self.fonts.entry((font_id[0], font.index)).or_insert_with(|| {
            font_ref().is_some_and(|font_ref| {
                self.context.builder_with_id(font_ref, font_id).build().has_color_bitmaps()
            })
        });
        if !is_color || stroke {
            return is_color;
        }
        let Some(font_ref) = font_ref() else { return true };
        let glyphs: Vec<_> = glyphs.collect();
        let key = |glyph: &parley::layout::Glyph| {
            (font_id[0], font.index, glyph.id as u16, font_size.get().to_bits())
        };
        if self.glyphs.len() + glyphs.len() > Self::MAX_GLYPHS {
            self.glyphs.clear();
        }
        let mut scaler = glyphs
            .iter()
            .any(|glyph| !self.glyphs.contains_key(&key(glyph)))
            .then(|| self.context.builder_with_id(font_ref, font_id).size(font_size.get()).build());
        for glyph in &glyphs {
            let cached = self.glyphs.entry(key(glyph)).or_insert_with(|| {
                Self::render(
                    scaler.as_mut().expect("built for the missing glyphs"),
                    glyph.id as u16,
                )
            });
            // Glyphs without a bitmap are skipped, not drawn with the QRawFont: in Noto Color
            // Emoji these draw nothing (the space, the zero-width joiner, the tags of a
            // subdivision flag), and it has no outlines (`glyf`, `CFF`) to fall back on.
            let Some(ColorBitmapGlyph { pixmap, left, top }) = cached else { continue };
            let x = glyph.x + *left as f32;
            let y = glyph.y + y_offset.get() - *top as f32;
            cpp! { unsafe [painter as "QPainterPtr*", pixmap as "const QPixmap*", x as "float",
                           y as "float"] {
                (*painter)->drawPixmap(QPointF(x, y), *pixmap);
            }}
        }
        true
    }

    fn render(scaler: &mut swash::scale::Scaler, glyph_id: u16) -> Option<ColorBitmapGlyph> {
        use swash::scale::{StrikeWith, image::Content};
        let image = scaler.scale_color_bitmap(glyph_id, StrikeWith::BestFit)?;
        if image.content != Content::Color || image.placement.width == 0 {
            return None;
        }
        let width = image.placement.width as i32;
        let height = image.placement.height as i32;
        let data = image.data.as_ptr();
        // swash decodes the strikes' PNGs to RGBA with straight alpha.
        let pixmap = cpp! { unsafe [data as "const uchar*", width as "int", height as "int"]
                -> qttypes::QPixmap as "QPixmap" {
            QImage img(data, width, height, width * 4, QImage::Format_RGBA8888);
            return QPixmap::fromImage(img);
        }};
        Some(ColorBitmapGlyph { pixmap, left: image.placement.left, top: image.placement.top })
    }
}

fn shared_image_buffer_to_pixmap(buffer: &SharedImageBuffer) -> Option<qttypes::QPixmap> {
    let (format, bytes_per_line, bytes) = match buffer {
        SharedImageBuffer::RGBA8(img) => {
            (qttypes::ImageFormat::RGBA8888, img.width() * 4, img.as_bytes())
        }
        SharedImageBuffer::RGBA8Premultiplied(img) => {
            (qttypes::ImageFormat::RGBA8888_Premultiplied, img.width() * 4, img.as_bytes())
        }
        SharedImageBuffer::RGB8(img) => {
            (qttypes::ImageFormat::RGB888, img.width() * 3, img.as_bytes())
        }
        #[cfg(feature = "image-pixel-format-rgb565")]
        SharedImageBuffer::RGB565(img) => {
            (qttypes::ImageFormat::RGB16, img.width() * 2, img.as_bytes())
        }
        #[cfg(feature = "image-pixel-format-gray8")]
        SharedImageBuffer::Gray8(img) => {
            (qttypes::ImageFormat::Grayscale8, img.width(), img.as_bytes())
        }
        _ => return None,
    };
    let width: i32 = buffer.width() as _;
    let height: i32 = buffer.height() as _;
    // QImage reads height * bytes_per_line through this pointer whatever the buffer holds (#13491).
    assert!(bytes.len() as u64 >= buffer.height() as u64 * bytes_per_line as u64);
    let buffer_ptr = bytes.as_ptr();
    let pixmap = cpp! { unsafe [format as "QImage::Format", width as "int", height as "int", bytes_per_line as "uint32_t", buffer_ptr as "const uchar *"] -> qttypes::QPixmap as "QPixmap" {
        QImage img(buffer_ptr, width, height, bytes_per_line, format);
        return QPixmap::fromImage(img);
    } };
    Some(pixmap)
}

/// What an item draws.
type ItemPixmap = Rc<qttypes::QPixmap>;

/// Returns the pixmap of `image`, rendered at `source_size` if it's an SVG,
/// for what isn't drawn as an item of a window. It's shared through the thread's context.
pub(crate) fn image_to_pixmap(
    image: &ImageInner,
    source_size: Option<euclid::Size2D<u32, PhysicalPx>>,
) -> Option<qttypes::QPixmap> {
    image_to_item_pixmap(image, source_size, ImageCaches::current())
        .map(|item| qttypes::QPixmap::clone(&item))
}

/// Returns the pixmap of `image`, rendered at `source_size` if it's an SVG.
/// The pixmap of an image with a cache key, other than an SVG, is shared through `caches`.
fn image_to_item_pixmap(
    image: &ImageInner,
    source_size: Option<euclid::Size2D<u32, PhysicalPx>>,
    caches: Rc<ImageCaches>,
) -> Option<ItemPixmap> {
    let cache = RendererImageCache::<ImageCacheKey, qttypes::QPixmap>::new(caches);
    let svg_cache = cache.svg_cache();
    let Some(key) = ImageCacheKey::new(image).filter(|_| !image.is_svg()) else {
        let buffer = svg_cache.render_to_buffer(image, source_size)?;
        return shared_image_buffer_to_pixmap(&buffer).map(Into::into);
    };
    cache.image(Some(key), || {
        let buffer = svg_cache.render_to_premultiplied_buffer(image, None)?;
        let pixmap = shared_image_buffer_to_pixmap(&buffer)?;
        let size = pixmap.size();
        Some((pixmap, size.width as usize * size.height as usize * 4))
    })
}

/// Converts a Qt image to a Slint `SharedPixelBuffer<Rgba8Pixel>`, repacking each
/// scan line so the result has no row padding. Returns `None` for empty images.
pub(crate) fn qimage_to_shared_pixel_buffer(
    mut image: qttypes::QImage,
) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let size = image.size();
    if size.width == 0 || size.height == 0 {
        return None;
    }
    let bytes = cpp!(unsafe [mut image as "QImage"] -> qttypes::QByteArray as "QByteArray" {
        image.convertTo(QImage::Format_RGBA8888);
        const int row_bytes = image.width() * 4;
        QByteArray packed;
        packed.resize(row_bytes * image.height());
        // QImage may pad scan lines for alignment, so we can't just copy sizeInBytes()
        // — pack row-by-row into a tight width*height*4 buffer.
        for (int y = 0; y < image.height(); ++y) {
            memcpy(packed.data() + y * row_bytes, image.constScanLine(y), row_bytes);
        }
        return packed;
    });
    Some(SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(
        bytes.to_slice(),
        size.width,
        size.height,
    ))
}

impl QtItemRenderer<'_> {
    /// How much the painter's transform magnifies in the direction where it magnifies the most,
    /// see [`i_slint_core::graphics::transform_max_scale`].
    fn painter_max_scale(&mut self) -> f32 {
        let painter: &mut QPainterPtr = &mut self.painter;
        let mut m = [0f32; 4];
        let m_ptr = m.as_mut_ptr();
        cpp!(unsafe [painter as "QPainterPtr*", m_ptr as "float*"] {
            const QTransform t = (*painter)->transform();
            m_ptr[0] = t.m11();
            m_ptr[1] = t.m12();
            m_ptr[2] = t.m21();
            m_ptr[3] = t.m22();
        });
        i_slint_core::graphics::transform_max_scale(m[0], m[1], m[2], m[3])
    }

    fn draw_image_impl(
        &mut self,
        item_rc: &ItemRc,
        size: LogicalSize,
        image: Pin<&dyn i_slint_core::item_rendering::RenderImage>,
    ) {
        let source_rect = image.source_clip().filter(|rect| {
            let source_size = image.source().size().cast();
            rect.origin.x != 0
                || rect.origin.y != 0
                || rect.size.width != source_size.width
                || rect.size.height != source_size.height
        });

        let scale_factor = self.scale_factor();
        // Only an SVG is rasterized for the transform and the Qt ratio, so only then are they read.
        let is_svg = <&ImageInner>::from(&image.source()).is_svg() && source_rect.is_none();
        let (transform_scale, qt_ratio) = if is_svg {
            let transform_scale = self.painter_max_scale();
            // In order to render at the actual size, we need the Qt ratio from the window
            let painter: &mut QPainterPtr = &mut self.painter;
            let device_pixel_ratio = cpp! { unsafe [painter as "QPainterPtr*"] -> f32 as "float" {
                return (*painter)->device()->devicePixelRatioF();
            }};
            (transform_scale, device_pixel_ratio / scale_factor.get())
        } else {
            (1., 1.)
        };

        let pixmap = self.cache.get_or_update_cache_entry_unless(
            item_rc,
            || {
                let source = image.source();
                let origin = source.size();
                let source: &ImageInner = (&source).into();

                // Source size & clipping is not implemented yet for SVGs, so they draw unsized.
                let source_size = if is_svg {
                    i_slint_core::graphics::transformed_scalable_render_size(
                        origin,
                        image.image_fit(),
                        // Query target_width/height here again to ensure that changes will invalidate the item rendering cache.
                        image.target_size(),
                        scale_factor,
                        image.tiling(),
                        transform_scale,
                    )
                    .map(|size| (size.cast::<f32>() * qt_ratio).cast::<u32>())
                } else {
                    None
                };

                image_to_item_pixmap(
                    source,
                    source_size,
                    ImageCaches::of_window(WindowInner::from_pub(self.window)),
                )
                .map_or_else(Default::default, |item| {
                    let colorize = image.colorize();
                    if colorize.is_transparent() {
                        item
                    } else {
                        let mut pixmap = qttypes::QPixmap::clone(&item);
                        let pixmap_size = pixmap.size();
                        let brush: qttypes::QBrush = into_qbrush(
                            colorize,
                            pixmap_size.width.into(),
                            pixmap_size.height.into(),
                        );
                        cpp!(unsafe [mut pixmap as "QPixmap", brush as "QBrush"] {
                            QPainter p(&pixmap);
                            p.setCompositionMode(QPainter::CompositionMode_SourceIn);
                            p.fillRect(QRect(QPoint(), pixmap.size()), brush);
                        });
                        pixmap.into()
                    }
                })
            },
            // An SVG magnified more than when it was cached is rasterized again (#10903).
            // The pixmap holds `qt_ratio` pixels per rendered pixel.
            |item| {
                let size = item.size();
                is_svg
                    && i_slint_core::graphics::svg_needs_rasterizing_again(
                        IntSize::new(
                            (size.width as f32 / qt_ratio).ceil() as u32,
                            (size.height as f32 / qt_ratio).ceil() as u32,
                        ),
                        &image.source(),
                        image.image_fit(),
                        image.target_size(),
                        scale_factor,
                        image.tiling(),
                        transform_scale,
                    )
            },
        );

        let pixmap = qttypes::QPixmap::clone(&pixmap);
        let image_size = pixmap.size();
        let source_rect = source_rect
            .unwrap_or_else(|| euclid::rect(0, 0, image_size.width as _, image_size.height as _));

        let fit = if let ImageInner::NineSlice(nine) = <&ImageInner>::from(&image.source()) {
            i_slint_core::graphics::fit9slice(
                nine.0.size(),
                nine.1,
                size * scale_factor,
                scale_factor,
                image.alignment(),
                image.tiling(),
            )
            .collect::<Vec<_>>()
        } else {
            i_slint_core::graphics::fit(
                image.image_fit(),
                size * scale_factor,
                source_rect,
                scale_factor,
                image.alignment(),
                image.tiling(),
            )
            .into_iter()
            .collect()
        };

        for fit in fit {
            let dest_rect = qttypes::QRectF {
                x: fit.offset.x as _,
                y: fit.offset.y as _,
                width: fit.size.width as _,
                height: fit.size.height as _,
            };
            let source_rect = qttypes::QRectF {
                x: fit.clip_rect.origin.x as _,
                y: fit.clip_rect.origin.y as _,
                width: fit.clip_rect.size.width as _,
                height: fit.clip_rect.size.height as _,
            };

            let painter: &mut QPainterPtr = &mut self.painter;
            let smooth: bool = image.rendering() == ImageRendering::Smooth;
            if let Some(offset) = fit.tiled {
                let scale_x: f32 = fit.source_to_target_x;
                let scale_y: f32 = fit.source_to_target_y;
                let offset = qttypes::QPoint { x: offset.x as _, y: offset.y as _ };
                cpp! { unsafe [
                    painter as "QPainterPtr*", pixmap as "QPixmap", source_rect as "QRectF",
                    dest_rect as "QRectF", smooth as "bool", scale_x as "float", scale_y as "float",
                    offset as "QPoint"
                    ] {
                        (*painter)->save();
                        (*painter)->setRenderHint(QPainter::SmoothPixmapTransform, smooth);
                        auto transform = QTransform::fromScale(1 / scale_x, 1 / scale_y);
                        auto scaled_destination = (dest_rect * transform).boundingRect();
                        QPixmap source_pixmap = pixmap.copy(source_rect.toRect());
                        (*painter)->scale(scale_x, scale_y);
                        (*painter)->drawTiledPixmap(scaled_destination, source_pixmap, offset);
                        (*painter)->restore();
                    }
                };
            } else {
                cpp! { unsafe [
                        painter as "QPainterPtr*",
                        pixmap as "QPixmap",
                        source_rect as "QRectF",
                        dest_rect as "QRectF",
                        smooth as "bool"] {
                    (*painter)->save();
                    (*painter)->setRenderHint(QPainter::SmoothPixmapTransform, smooth);
                    (*painter)->drawPixmap(dest_rect, pixmap, source_rect);
                    (*painter)->restore();
                }};
            }
        }
    }

    fn draw_rectangle_impl(
        painter: &mut QPainterPtr,
        mut rect: qttypes::QRectF,
        brush: Brush,
        border_color: Brush,
        mut border_width: f32,
        border_radius: LogicalBorderRadius,
    ) {
        if border_color.is_transparent() {
            border_width = 0.;
        };
        let brush: qttypes::QBrush = into_qbrush(brush, rect.width, rect.height);
        let border_color: qttypes::QBrush = into_qbrush(border_color, rect.width, rect.height);
        let top_left_radius = border_radius.top_left;
        let top_right_radius = border_radius.top_right;
        let bottom_left_radius = border_radius.bottom_left;
        let bottom_right_radius = border_radius.bottom_right;
        border_width = border_width.min(rect.height.min(rect.width) as f32 / 2.);
        cpp! { unsafe [
                painter as "QPainterPtr*",
                brush as "QBrush",
                border_color as "QBrush",
                border_width as "float",
                top_left_radius as "float",
                top_right_radius as "float",
                bottom_left_radius as "float",
                bottom_right_radius as "float",
                mut rect as "QRectF"] {
            (*painter)->save();
            auto cleanup = qScopeGuard([&] { (*painter)->restore(); });
            (*painter)->setBrush(brush);
            QPen pen = border_width > 0 ? QPen(border_color, border_width, Qt::SolidLine, Qt::FlatCap, Qt::MiterJoin) : Qt::NoPen;
            if (top_left_radius <= 0 && top_right_radius <= 0 && bottom_left_radius <= 0 && bottom_right_radius <= 0) {
                if (!border_color.isOpaque() && border_width > 1) {
                    // In case of transparent pen, we want the background to cover the whole rectangle, which Qt doesn't do.
                    // So first draw the background, then draw the pen over it
                    (*painter)->setPen(Qt::NoPen);
                    (*painter)->drawRect(rect);
                    (*painter)->setBrush(QBrush());
                }
                rect.adjust(border_width / 2, border_width / 2, -border_width / 2, -border_width / 2);
                (*painter)->setPen(pen);
                (*painter)->drawRect(rect);
            } else {
                if (!border_color.isOpaque() && border_width > 1) {
                    // See adjustment below
                    float tl_r = qFuzzyIsNull(top_left_radius) ? top_left_radius : qMax(border_width/2, top_left_radius);
                    float tr_r = qFuzzyIsNull(top_right_radius) ? top_right_radius : qMax(border_width/2, top_right_radius);
                    float br_r = qFuzzyIsNull(bottom_right_radius) ? bottom_right_radius : qMax(border_width/2, bottom_right_radius);
                    float bl_r = qFuzzyIsNull(bottom_left_radius) ? bottom_left_radius : qMax(border_width/2, bottom_left_radius);
                    // In case of transparent pen, we want the background to cover the whole rectangle, which Qt doesn't do.
                    // So first draw the background, then draw the pen over it
                    (*painter)->setPen(Qt::NoPen);
                    (*painter)->drawPath(to_painter_path(rect, tl_r, tr_r, br_r, bl_r));
                    (*painter)->setBrush(QBrush());
                }
                // Qt's border radius is in the middle of the border. But we want it to be the radius of the rectangle itself.
                // This is incorrect if border_radius < border_width/2,  but this can't be fixed. Better to have a radius a bit too big than no radius at all
                float tl_r = qMax(0.0f, top_left_radius - border_width / 2);
                float tr_r = qMax(0.0f, top_right_radius - border_width / 2);
                float br_r = qMax(0.0f, bottom_right_radius - border_width / 2);
                float bl_r = qMax(0.0f, bottom_left_radius - border_width / 2);
                rect.adjust(border_width / 2, border_width / 2, -border_width / 2, -border_width / 2);
                (*painter)->setPen(pen);
                (*painter)->drawPath(to_painter_path(rect, tl_r, tr_r, br_r, bl_r));
            }
        }}
    }

    fn render_layer(
        &mut self,
        item_rc: &ItemRc,
        layer_size_fn: &dyn Fn() -> LogicalSize,
    ) -> qttypes::QPixmap {
        let layer = self.cache.get_or_update_cache_entry(item_rc,  || {
            let painter: &mut QPainterPtr = &mut self.painter;
            let dpr = cpp! { unsafe [painter as "QPainterPtr*"] -> f32 as "float" {
                return (*painter)->paintEngine()->paintDevice()->devicePixelRatioF();
            }};

            let layer_size = layer_size_fn();
            let layer_size = qttypes::QSize {
                width: (layer_size.width * dpr) as _,
                height: (layer_size.height * dpr) as _,
            };

            // Skip rendering if the size is zero since QPainter fails to draw
            // on an empty QImage (and also to avoid wasting CPU cycles).
            if layer_size.width == 0 || layer_size.height == 0 {
                return Default::default();
            }

            let mut layer_image = qttypes::QImage::new(layer_size, qttypes::ImageFormat::ARGB32_Premultiplied);
            layer_image.fill(qttypes::QColor::from_rgba_f(0., 0., 0., 0.));

            *self.metrics.layers_created.as_mut().unwrap() += 1;

            let img_ref: &mut qttypes::QImage = &mut layer_image;
            let mut layer_painter = cpp!(unsafe [img_ref as "QImage*", dpr as "float"] -> QPainterPtr as "QPainterPtr" {
                img_ref->setDevicePixelRatio(dpr);
                auto painter = std::make_unique<QPainter>(img_ref);
                painter->setClipRect(0, 0, img_ref->width(), img_ref->height());
                painter->setRenderHints(QPainter::Antialiasing | QPainter::SmoothPixmapTransform);
                return painter;
            });

            std::mem::swap(&mut self.painter, &mut layer_painter);

            let window_adapter = self.window().window_adapter();

            i_slint_core::item_rendering::render_item_children(
                self,
                item_rc.item_tree(),
                item_rc.index() as isize, &window_adapter
            );

            std::mem::swap(&mut self.painter, &mut layer_painter);
            drop(layer_painter);

            qttypes::QPixmap::from(layer_image).into()
        });
        qttypes::QPixmap::clone(&layer)
    }

    fn render_and_blend_layer(&mut self, alpha_tint: f32, item_rc: &ItemRc) -> RenderingResult {
        let window_adapter = self.window().window_adapter();
        let current_clip = self.get_current_clip();
        let mut layer_image = self.render_layer(item_rc, &|| {
            // FIXME: We don't need to include the size of the opacity item itself, since it has no content.
            let children_rect = i_slint_core::properties::evaluate_no_tracking(|| {
                item_rc.geometry().union(
                    &i_slint_core::item_rendering::item_children_bounding_rect(
                        item_rc,
                        &window_adapter,
                    )
                    .intersection(&current_clip)
                    .unwrap_or_default(),
                )
            });
            children_rect.size
        });
        self.save_state();
        self.pixel_align_origin();
        self.apply_opacity(alpha_tint);
        {
            let painter: &mut QPainterPtr = &mut self.painter;
            let layer_image_ref: &mut qttypes::QPixmap = &mut layer_image;
            cpp! { unsafe [
                    painter as "QPainterPtr*",
                    layer_image_ref as "QPixmap*"
                ] {
                (*painter)->drawPixmap(0, 0, *layer_image_ref);
            }}
        }
        self.restore_state();
        RenderingResult::ContinueRenderingWithoutChildren
    }

    fn pixel_align_origin(&mut self) {
        let painter: &mut QPainterPtr = &mut self.painter;
        cpp! { unsafe [painter as "const QPainterPtr*" ] {
            QTransform t = (*painter)->transform();

            // Check for no rotation / shear / scale
            if (qFuzzyIsNull(t.m12()) && qFuzzyIsNull(t.m21()) && qFuzzyCompare(t.m11(), 1.0) && qFuzzyCompare(t.m22(), 1.0)) {
                QPointF deviceOrigin = t.map(QPointF(0, 0));

                QPointF delta(
                    std::round(deviceOrigin.x()) - deviceOrigin.x(),
                    std::round(deviceOrigin.y()) - deviceOrigin.y()
                );

                (*painter)->translate(delta);
            }
        }}
    }
}

cpp! {{
    struct QWidgetDeleteLater
    {
        void operator()(QWidget *widget_ptr)
        {
            if (widget_ptr->parent()) {
                // if the widget is a popup, use deleteLater (#4129)
                widget_ptr->hide();
                widget_ptr->deleteLater();
            } else {
                // Otherwise, use normal delete as it would otherwise cause crash at exit (#7570)
                delete widget_ptr;
                // Without a running event loop, the objects that styles such as Breeze or Adwaita
                // deleteLater() would only be deleted at exit, after Qt's animation timer (#8945).
                if (QThread::currentThread()->loopLevel() == 0) {
                    QCoreApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
                }
            }
        }
    };
}}

cpp_class!(pub(crate) unsafe struct QWidgetPtr as "std::unique_ptr<QWidget, QWidgetDeleteLater>");

pub struct QtWindow {
    widget_ptr: QWidgetPtr,
    pub(crate) window: i_slint_core::api::Window,
    self_weak: Weak<Self>,

    rendering_metrics_collector: RefCell<Option<Rc<RenderingMetricsCollector>>>,

    cache: ItemCache<ItemPixmap>,
    image_cache_last_drawing: LastDrawing,
    text_layout_cache: sharedparley::TextLayoutCache,

    tree_structure_changed: RefCell<bool>,

    // Last icon image set on the window
    window_icon_cache_key: RefCell<Option<ImageCacheKey>>,

    /// For a popup: the origin of the anchor rectangle, relative to the parent window,
    /// as last passed to `set_position`.
    popup_anchor_position: Cell<Option<LogicalPoint>>,
    /// For a popup: the anchor data last passed to `set_position_anchor`.
    popup_anchor: RefCell<Option<items::PopupAnchor>>,
    /// For a popup: the size last requested with `set_size`, before any constraint
    /// adjustment shrank it.
    popup_requested_size: Cell<Option<LogicalSize>>,
}

impl Drop for QtWindow {
    fn drop(&mut self) {
        let widget_ptr = self.widget_ptr();
        cpp! {unsafe [widget_ptr as "SlintWidget*"]  {
            // widget_ptr uses deleteLater to destroy the SlintWidget, we must prevent events to still call us
            widget_ptr->rust_window = nullptr;
        }};
    }
}

impl QtWindow {
    pub fn new() -> Rc<Self> {
        let rc = Rc::new_cyclic(|self_weak| {
            let window_ptr = self_weak.clone().into_raw();
            let widget_ptr = cpp! {unsafe [window_ptr as "void*"] -> QWidgetPtr as "std::unique_ptr<QWidget, QWidgetDeleteLater>" {
                ensure_initialized(true);
                auto widget = std::unique_ptr<SlintWidget, QWidgetDeleteLater>(new SlintWidget, QWidgetDeleteLater());

                auto accessibility = new Slint_accessible_window(widget.get(), window_ptr);
                QAccessible::registerAccessibleInterface(accessibility);

                return widget;
            }};

            QtWindow {
                widget_ptr,
                window: i_slint_core::api::Window::new(self_weak.clone() as _),
                self_weak: self_weak.clone(),
                rendering_metrics_collector: Default::default(),
                cache: Default::default(),
                image_cache_last_drawing: Default::default(),
                text_layout_cache: Default::default(),
                tree_structure_changed: RefCell::new(false),
                window_icon_cache_key: Default::default(),
                popup_anchor_position: Default::default(),
                popup_anchor: Default::default(),
                popup_requested_size: Default::default(),
            }
        });
        let widget_ptr = rc.widget_ptr();
        let rust_window = Rc::as_ptr(&rc);
        cpp! {unsafe [widget_ptr as "SlintWidget*", rust_window as "void*"]  {
            widget_ptr->rust_window = rust_window;
        }};
        ALL_WINDOWS.with(|aw| aw.borrow_mut().push(rc.self_weak.clone()));
        rc
    }

    /// Return the QWidget*
    pub fn widget_ptr(&self) -> NonNull<()> {
        unsafe { std::mem::transmute_copy::<QWidgetPtr, NonNull<_>>(&self.widget_ptr) }
    }

    /// Returns a strong reference to the window from a non-null `SlintWidget::rust_window`.
    ///
    /// Hold it while handling an event: closing a popup can drop the last other reference
    /// to the popup's window.
    ///
    /// # Safety
    /// `ptr` must be the non-null `rust_window` of a `SlintWidget`.
    unsafe fn from_widget(ptr: *const QtWindow) -> Rc<QtWindow> {
        unsafe {
            Rc::increment_strong_count(ptr);
            Rc::from_raw(ptr)
        }
    }

    // A context menu event was delivered by Qt that was not caused by a mouse input.
    // The closest equivalent we have in Slint is a KeyEvent with the `Menu` key.
    //
    // Note that Qt also sends this event if the user presses Shift+F10 on Windows, but that
    // information is lost at this point, so we still map it to the menu key (see #11591).
    fn context_menu_event(&self) {
        let menu_key: SharedString = i_slint_core::platform::Key::Menu.into();
        self.window.dispatch_event(WindowEvent::KeyPressed { text: menu_key.clone() });
        self.window.dispatch_event(WindowEvent::KeyReleased { text: menu_key });
    }

    fn paint_event(&self, painter: QPainterPtr) {
        let runtime_window = WindowInner::from_pub(&self.window);
        let window_adapter = runtime_window.window_adapter();
        runtime_window.draw_contents(|components, post_render| {
            i_slint_core::animations::update_animations(i_slint_core::animations::Instant::now(
                runtime_window.context(),
            ));

            let mut renderer = QtItemRenderer {
                painter,
                cache: &self.cache,
                text_layout_cache: &self.text_layout_cache,
                window: &self.window,
                metrics: RenderingMetrics { layers_created: Some(0), ..Default::default() },
            };

            for (component, origin) in components {
                if let Some(component) = ItemTreeWeak::upgrade(component) {
                    i_slint_core::item_rendering::render_component_items(
                        &component,
                        &mut renderer,
                        *origin,
                        &window_adapter,
                    );
                }
            }

            post_render(&mut renderer);

            if let Some(collector) = &*self.rendering_metrics_collector.borrow() {
                let metrics = renderer.metrics.clone();
                collector.measure_frame_rendered(&mut renderer, metrics);
            }
        });
        ImageCaches::of_window(WindowInner::from_pub(&self.window))
            .trim_after_drawing(self.window.size(), &self.image_cache_last_drawing);

        if self.window.has_active_animations() {
            self.request_redraw();
        }

        // Update the accessibility tree (if the component tree has changed).
        if self.tree_structure_changed.replace(false) {
            let widget_ptr = self.widget_ptr();
            cpp! { unsafe [widget_ptr as "QWidget*"] {
                auto accessible = dynamic_cast<Slint_accessible_window*>(QAccessible::queryAccessibleInterface(widget_ptr));
                if (accessible->isUsed()) { accessible->updateAccessibilityTree(); }
            }};
        }

        timer_event();
    }

    /// Places a popup according to its anchor: the anchor point on the anchor rectangle, the
    /// gravity, the offset and the constraint adjustments.
    /// Does nothing until `set_position_anchor` was called.
    fn place_anchored_popup(&self) {
        let Some(anchor) = self.popup_anchor.borrow().clone() else { return };
        let anchor_position = self.popup_anchor_position.get().unwrap_or_default();
        let widget_ptr = self.widget_ptr();

        let current_size = cpp! {unsafe [widget_ptr as "QWidget*"] -> qttypes::QSize as "QSize" {
            return widget_ptr->size();
        }};
        let size = self
            .popup_requested_size
            .get()
            .unwrap_or_else(|| LogicalSize::new(current_size.width as _, current_size.height as _));
        let offset = LogicalPoint::new(anchor.x, anchor.y);

        let is_wayland = cpp! {unsafe [] -> bool as "bool" {
            return QGuiApplication::platformName().startsWith(QLatin1String("wayland"));
        }};
        if is_wayland {
            self.place_anchored_popup_wayland(anchor, anchor_position, offset, size);
            return;
        }

        // The space available for the popup, relative to the parent window like the anchor
        // rectangle.
        let available = cpp! {unsafe [widget_ptr as "QWidget*"] -> qttypes::QRectF as "QRectF" {
            const auto *parent = widget_ptr->parentWidget();
            const auto *reference = parent ? parent : widget_ptr;
            const auto *screen = reference->screen();
            if (!screen)
                return QRectF();
            QRectF geometry = screen->availableGeometry();
            if (parent)
                geometry.translate(-parent->mapToGlobal(QPoint(0, 0)));
            return geometry;
        }};
        let clip_region = LogicalRect::new(
            LogicalPoint::new(available.x as _, available.y as _),
            LogicalSize::new(available.width as _, available.height as _),
        );

        let rect = i_slint_core::window::popup::place_popup(
            anchor,
            anchor_position,
            offset,
            size,
            &clip_region,
        );

        let pos = qttypes::QPoint { x: rect.origin.x.round() as _, y: rect.origin.y.round() as _ };
        let new_size = qttypes::QSize {
            width: rect.size.width.round() as _,
            height: rect.size.height.round() as _,
        };
        let resized =
            new_size.width != current_size.width || new_size.height != current_size.height;
        cpp! {unsafe [widget_ptr as "QWidget*", pos as "QPoint", new_size as "QSize", resized as "bool"] {
            const auto *parent = widget_ptr->parentWidget();
            widget_ptr->move(parent ? parent->mapToGlobal(QPoint(0, 0)) + pos : pos);
            if (resized)
                widget_ptr->resize(new_size);
        }};
        if resized {
            self.resize_event(new_size);
        }
    }

    // Use qt's wayland interface for anchoring
    fn place_anchored_popup_wayland(
        &self,
        anchor: items::PopupAnchor,
        anchor_position: LogicalPoint,
        offset: LogicalPoint,
        size: LogicalSize,
    ) {
        // Qt doesn't expose `xdg_positioner.set_offset`, so the offset moves the anchor rectangle.
        let anchor_rect = qttypes::QRectF {
            x: (anchor_position.x + offset.x) as _,
            y: (anchor_position.y + offset.y) as _,
            width: anchor.width.max(1 as _) as _,
            height: anchor.height.max(1 as _) as _,
        };
        let anchor_edges = anchor_location_to_qt_edges(anchor.location);
        let gravity_edges = gravity_to_qt_edges(anchor.gravity);
        let constraint_adjustment = constraint_adjustment_to_xdg(
            &anchor.constraint_adjustment_x,
            &anchor.constraint_adjustment_y,
        );

        // Qt only sends the new positioner to the compositor when the popup moves, so move it to
        // where it goes without constraints.
        let mut unconstrained = anchor;
        for adjustment in
            [&mut unconstrained.constraint_adjustment_x, &mut unconstrained.constraint_adjustment_y]
        {
            adjustment.slide = false;
            adjustment.flip = false;
            adjustment.resize = false;
        }
        let rect = i_slint_core::window::popup::place_popup(
            unconstrained,
            anchor_position,
            offset,
            size,
            &LogicalRect::zero(),
        );
        let pos = qttypes::QPoint { x: rect.origin.x.round() as _, y: rect.origin.y.round() as _ };

        let widget_ptr = self.widget_ptr();
        cpp! {unsafe [widget_ptr as "QWidget*", anchor_rect as "QRectF", anchor_edges as "int", gravity_edges as "int", constraint_adjustment as "uint", pos as "QPoint"] {
            // Creates the QWindow if the popup wasn't shown yet.
            (void)widget_ptr->winId();
            if (auto *window = widget_ptr->windowHandle()) {
                window->setProperty("_q_waylandPopupAnchorRect", anchor_rect.toRect());
                window->setProperty("_q_waylandPopupAnchor", QVariant::fromValue(Qt::Edges(QFlag(anchor_edges))));
                window->setProperty("_q_waylandPopupGravity", QVariant::fromValue(Qt::Edges(QFlag(gravity_edges))));
                window->setProperty("_q_waylandPopupConstraintAdjustment", constraint_adjustment);
            }
            const auto *parent = widget_ptr->parentWidget();
            widget_ptr->move(parent ? parent->mapToGlobal(QPoint(0, 0)) + pos : pos);
        }};
    }

    fn resize_event(&self, size: qttypes::QSize) {
        self.window().dispatch_event(WindowEvent::Resized {
            size: i_slint_core::api::LogicalSize::new(size.width as _, size.height as _),
        });
    }

    fn mouse_event(&self, event: BackendMouseEvent) {
        self.window.dispatch_event(WindowEvent::internal(event));
        timer_event();
    }

    /// A drag left the window: tear down the hover state like a pointer exit,
    /// but off the `dispatch_event` path, so that it isn't observed as the pointer leaving the window.
    fn drag_leave_event(&self) {
        WindowInner::from_pub(&self.window).process_drag_event(BackendDragEvent::Leave);
        timer_event();
    }

    /// Dispatch a Qt drag/drop event. `allowed` is `event->possibleActions()` and
    /// `proposed` is `event->proposedAction()` as `Qt::DropAction` bitmask values
    /// (see `key_generated::Qt_DropAction_*`). `image` is the source's image payload
    /// when one is offered, or a default (null) `QImage` otherwise. `files` holds the
    /// source's local file paths. Returns the negotiated `Qt::DropAction`
    /// (`Qt_DropAction_IgnoreAction` when no `DropArea` accepted) for the caller
    /// to feed back into `QDropEvent::setDropAction` + `accept()`.
    fn drag_event(
        &self,
        pos: qttypes::QPoint,
        text: qttypes::QString,
        image: qttypes::QImage,
        files: qttypes::QStringList,
        allowed: u32,
        proposed: u32,
        is_drop: bool,
    ) -> u32 {
        let position = i_slint_core::api::LogicalPosition::new(pos.x as f32, pos.y as f32);
        let allowed_actions = AllowedDragActions {
            copy: allowed & key_generated::Qt_DropAction_CopyAction != 0,
            move_: allowed
                & (key_generated::Qt_DropAction_MoveAction
                    | key_generated::Qt_DropAction_TargetMoveAction)
                != 0,
            link: allowed & key_generated::Qt_DropAction_LinkAction != 0,
        };
        let mut data = DataTransfer::default();
        let text = text.to_shared_string();
        if !text.is_empty() {
            data.set_plain_text(text);
        }
        if let Some(buffer) = qimage_to_shared_pixel_buffer(image) {
            data.set_image(i_slint_core::graphics::Image::from_rgba8(buffer));
        }
        if files.len() > 0 {
            data.set_file_paths(files.into_iter().map(|f| f.to_string()));
        }
        let mut drop_event = DropEvent::default();
        drop_event.data = data;
        drop_event.position = position;
        drop_event.proposed_action = qt_drop_action_to_slint(proposed);
        let drag_event = if is_drop {
            BackendDragEvent::Drop { event: drop_event, allowed: allowed_actions }
        } else {
            BackendDragEvent::Move { event: drop_event, allowed: allowed_actions }
        };
        let chosen = WindowInner::from_pub(&self.window).process_drag_event(drag_event);
        timer_event();
        chosen.map(slint_drag_action_to_qt).unwrap_or(key_generated::Qt_DropAction_IgnoreAction)
    }

    fn key_event(&self, key: i32, text: qttypes::QString, released: bool, repeat: bool) {
        i_slint_core::animations::update_animations(i_slint_core::animations::Instant::now(
            WindowInner::from_pub(&self.window).context(),
        ));
        let text: String = text.into();

        let text = qt_key_to_string(key as key_generated::Qt_Key, text);

        let event = if released {
            WindowEvent::KeyReleased { text }
        } else if repeat {
            WindowEvent::KeyPressRepeated { text }
        } else {
            WindowEvent::KeyPressed { text }
        };
        self.window.dispatch_event(event);

        timer_event();
    }

    fn window_state_event(&self) {
        let widget_ptr = self.widget_ptr();

        // This function is called from the changeEvent slot which triggers whenever
        // one of these properties changes. To prevent recursive call issues (e.g.,
        // set_fullscreen -> update_window_properties -> changeEvent ->
        // window_state_event -> set_fullscreen), we avoid resetting the internal state
        // when it already matches the Qt state.

        let minimized = cpp! { unsafe [widget_ptr as "QWidget*"] -> bool as "bool" {
            return widget_ptr->isMinimized();
        }};

        if minimized != self.window().is_minimized() {
            self.window().set_minimized(minimized);
        }

        let maximized = cpp! { unsafe [widget_ptr as "QWidget*"] -> bool as "bool" {
            return widget_ptr->isMaximized();
        }};

        if maximized != self.window().is_maximized() {
            self.window().set_maximized(maximized);
        }

        let fullscreen = cpp! { unsafe [widget_ptr as "QWidget*"] -> bool as "bool" {
            return widget_ptr->isFullScreen();
        }};

        if fullscreen != self.window().is_fullscreen() {
            self.window().set_fullscreen(fullscreen);
        }
    }
}

impl WindowAdapter for QtWindow {
    fn window(&self) -> &i_slint_core::api::Window {
        &self.window
    }

    fn renderer(&self) -> &dyn Renderer {
        self
    }

    fn set_visible(&self, visible: bool) -> Result<(), PlatformError> {
        if let Some(xdg_app_id) = WindowInner::from_pub(&self.window)
            .xdg_app_id()
            .map(|s| qttypes::QString::from(s.as_str()))
        {
            cpp! {unsafe [xdg_app_id as "QString"] {
                QGuiApplication::setDesktopFileName(xdg_app_id);
            }};
        }

        if visible {
            let widget_ptr = self.widget_ptr();
            cpp! {unsafe [widget_ptr as "QWidget*"] {
                // Workaround QWidget::show() bounding the size hint to 2/3 of the screen.
                if (widget_ptr->isWindow() && !widget_ptr->testAttribute(Qt::WA_Resized)) {
                    if (auto size = widget_ptr->sizeHint(); size.isValid()) {
                        widget_ptr->resize(size.boundedTo(widget_ptr->screen()->availableSize()));
                    }
                }
                widget_ptr->show();
            }};
            let qt_platform_name = cpp! {unsafe [] -> qttypes::QString as "QString" {
                return QGuiApplication::platformName();
            }};
            *self.rendering_metrics_collector.borrow_mut() = RenderingMetricsCollector::new(
                &format!("Qt backend (platform {})", qt_platform_name),
            );
            Ok(())
        } else {
            self.rendering_metrics_collector.take();
            let widget_ptr = self.widget_ptr();
            cpp! {unsafe [widget_ptr as "QWidget*"] {

                bool wasVisible = widget_ptr->isVisible();

                widget_ptr->hide();
                // Hiding ends the relationship with the parent set by show_with_options().
                // Clear it before counting the windows that are left, which counts transient windows.
                if (widget_ptr->isWindow()) {
                    if (auto window = widget_ptr->windowHandle()) {
                        window->setTransientParent(nullptr);
                    }
                }
                if (wasVisible) {
                    // Since we don't call close(), try to compute whether this was the last window and that
                    // we must end the application
                    auto windows = QGuiApplication::topLevelWindows();
                    bool visible_windows_left = std::any_of(windows.begin(), windows.end(), [](auto window) {
                        return window->isVisible() || window->transientParent();
                    });
                    g_lastWindowClosed = !visible_windows_left;
                }
            }};

            Ok(())
        }
    }

    fn position(&self) -> Option<i_slint_core::api::PhysicalPosition> {
        let widget_ptr = self.widget_ptr();
        let qp = cpp! {unsafe [widget_ptr as "QWidget*"] -> qttypes::QPoint as "QPoint" {
            return widget_ptr->pos();
        }};
        // Qt returns logical coordinates, so scale those!
        i_slint_core::api::LogicalPosition::new(qp.x as _, qp.y as _)
            .to_physical(self.window().scale_factor())
            .into()
    }

    fn set_position(&self, position: i_slint_core::api::WindowPosition) {
        if WindowInner::from_pub(&self.window).is_popup() {
            let logical_position = match position {
                i_slint_core::api::WindowPosition::Logical(logical) => logical,
                i_slint_core::api::WindowPosition::Physical(physical) => {
                    physical.to_logical(self.window().scale_factor())
                }
            };
            self.popup_anchor_position
                .set(Some(LogicalPoint::new(logical_position.x as _, logical_position.y as _)));
            if self.popup_anchor.borrow().is_some() {
                self.place_anchored_popup();
                return;
            }
        }
        let physical_position = position.to_physical(self.window().scale_factor());
        let widget_ptr = self.widget_ptr();
        let pos = qttypes::QPoint { x: physical_position.x as _, y: physical_position.y as _ };
        cpp! {unsafe [widget_ptr as "QWidget*", pos as "QPoint"] {
            const auto* parent = widget_ptr->parentWidget();
            if (parent) {
                widget_ptr->move(parent->mapToGlobal(QPoint(0,0)) + pos);
            } else {
                widget_ptr->move(pos);
            }
        }};
    }

    fn set_size(&self, size: i_slint_core::api::WindowSize) {
        let logical_size = size.to_logical(self.window().scale_factor());
        let widget_ptr = self.widget_ptr();
        let sz: qttypes::QSize = into_qsize(logical_size);

        // Qt uses logical units!
        cpp! {unsafe [widget_ptr as "QWidget*", sz as "QSize"] {
            widget_ptr->resize(sz);
        }};

        self.resize_event(sz);

        if WindowInner::from_pub(&self.window).is_popup() {
            self.popup_requested_size
                .set(Some(LogicalSize::new(logical_size.width as _, logical_size.height as _)));
            self.place_anchored_popup();
        }
    }

    fn set_position_anchor(&self, anchor: &items::PopupAnchor) {
        *self.popup_anchor.borrow_mut() = Some(anchor.clone());
        self.place_anchored_popup();
    }

    fn size(&self) -> i_slint_core::api::PhysicalSize {
        let widget_ptr = self.widget_ptr();
        let s = cpp! {unsafe [widget_ptr as "QWidget*"] -> qttypes::QSize as "QSize" {
            return widget_ptr->size();
        }};
        i_slint_core::api::PhysicalSize::new(s.width as _, s.height as _)
    }

    fn request_redraw(&self) {
        let widget_ptr = self.widget_ptr();
        cpp! {unsafe [widget_ptr as "QWidget*"] {
            // If embedded as a QWidget, just use regular QWidget::update(), but if we're a top-level,
            // then use requestUpdate() to achieve frame-throttling.
            if (widget_ptr->parentWidget()) {
                widget_ptr->update();
            } else if (auto w = widget_ptr->window()->windowHandle()) {
                w->requestUpdate();
            }
        }}
    }

    /// Apply windows property such as title to the QWidget*
    fn update_window_properties(&self, properties: i_slint_core::window::WindowProperties<'_>) {
        let widget_ptr = self.widget_ptr();
        let title: qttypes::QString = properties.title().as_str().into();
        let Some(window_item) = WindowInner::from_pub(&self.window).window_item() else { return };
        let window_item = window_item.as_pin_ref();
        let no_frame = window_item.no_frame();
        let always_on_top = window_item.always_on_top();
        let mut size = qttypes::QSize {
            width: window_item.width().get().ceil() as _,
            height: window_item.height().get().ceil() as _,
        };

        if size.width == 0 || size.height == 0 {
            let existing_size = cpp!(unsafe [widget_ptr as "QWidget*"] -> qttypes::QSize as "QSize" {
                return widget_ptr->size();
            });
            if size.width == 0 {
                window_item.width.set(LogicalLength::new(existing_size.width as _));
                size.width = existing_size.width;
            }
            if size.height == 0 {
                window_item.height.set(LogicalLength::new(existing_size.height as _));
                size.height = existing_size.height;
            }
        }

        let background =
            into_qbrush(properties.background(), size.width.into(), size.height.into());

        let pixmap = match (&window_item.icon()).into() {
            &ImageInner::None => {
                if self.window_icon_cache_key.borrow().is_some() {
                    self.window_icon_cache_key.borrow_mut().take();
                    Some(qttypes::QPixmap::default())
                } else {
                    None
                }
            }
            r => {
                let icon_image_cache_key = ImageCacheKey::new(r);
                if *self.window_icon_cache_key.borrow() != icon_image_cache_key {
                    *self.window_icon_cache_key.borrow_mut() = icon_image_cache_key;
                    image_to_pixmap(r, None)
                } else {
                    None
                }
            }
        };
        if let Some(pixmap) = pixmap {
            cpp! {unsafe [widget_ptr as "QWidget*", pixmap as "QPixmap"] {
                widget_ptr->setWindowIcon(QIcon(pixmap));
            }};
        }

        let fullscreen: bool = properties.is_fullscreen();
        let minimized: bool = properties.is_minimized();
        let maximized: bool = properties.is_maximized();

        cpp! {unsafe [widget_ptr as "QWidget*",  title as "QString", size as "QSize", background as "QBrush", no_frame as "bool", always_on_top as "bool",
                      fullscreen as "bool", minimized as "bool", maximized as "bool"] {

            if (size != widget_ptr->size()) {
                widget_ptr->resize(size.expandedTo({1, 1}));
            }

            // Changing the flags of a window hides it.
            bool wasVisible = widget_ptr->isVisible();
            widget_ptr->setWindowFlag(Qt::FramelessWindowHint, no_frame);
            widget_ptr->setWindowFlag(Qt::WindowStaysOnTopHint, always_on_top);
            if (wasVisible && !widget_ptr->isVisible()) {
                widget_ptr->show();
            }

                        {
                // Depending on the request, we either set or clear the bits.
                // See also: https://doc.qt.io/qt-6/qt.html#WindowState-enum
                auto state = widget_ptr->windowState();

                if (fullscreen != widget_ptr->isFullScreen()) {
                    state = state ^ Qt::WindowFullScreen;
                }
                if (minimized != widget_ptr->isMinimized()) {
                    state = state ^ Qt::WindowMinimized;
                }
                if (maximized != widget_ptr->isMaximized()) {
                    state = state ^ Qt::WindowMaximized;
                }

                widget_ptr->setWindowState(state);
            }

            widget_ptr->setWindowTitle(title);
            auto pal = widget_ptr->palette();

            #if QT_VERSION >= QT_VERSION_CHECK(6, 0, 0)
            // If the background color is the same as what NativeStyleMetrics supplied from QGuiApplication::palette().color(QPalette::Window),
            // then the setColor (implicitly setBrush) call will not detach the palette. However it will set the resolveMask, which due to the
            // lack of a detach changes QGuiApplicationPrivate::app_pal's resolve mask and thus breaks future theme based palette changes.
            // Therefore we force a detach.
            // https://bugreports.qt.io/browse/QTBUG-98762
            {
                pal.setResolveMask(~pal.resolveMask());
                pal.setResolveMask(~pal.resolveMask());
            }
            #endif
            pal.setBrush(QPalette::Window, background);
            widget_ptr->setPalette(pal);
        }};

        let constraints = properties.layout_constraints();

        let min_size: qttypes::QSize = constraints.min.map_or_else(
            || qttypes::QSize { width: 0, height: 0 }, // (0x0) means unset min size for QWidget
            into_qsize,
        );

        const WIDGET_SIZE_MAX: u32 = 16_777_215;

        let max_size: qttypes::QSize = constraints.max.map_or_else(
            || qttypes::QSize { width: WIDGET_SIZE_MAX, height: WIDGET_SIZE_MAX },
            into_qsize,
        );

        cpp! {unsafe [widget_ptr as "QWidget*",  min_size as "QSize", max_size as "QSize"] {
            widget_ptr->setMinimumSize(min_size);
            widget_ptr->setMaximumSize(max_size);
        }};
    }

    fn internal(&self, _: i_slint_core::InternalToken) -> Option<&dyn WindowAdapterInternal> {
        Some(self)
    }
}

fn into_qsize(logical_size: i_slint_core::api::LogicalSize) -> qttypes::QSize {
    qttypes::QSize {
        width: logical_size.width.round() as _,
        height: logical_size.height.round() as _,
    }
}

// `Qt::Edge` values
const QT_TOP_EDGE: i32 = 0x1;
const QT_LEFT_EDGE: i32 = 0x2;
const QT_RIGHT_EDGE: i32 = 0x4;
const QT_BOTTOM_EDGE: i32 = 0x8;

/// Qt's xdg-shell plugin maps no edges to the center.
fn anchor_location_to_qt_edges(location: items::PopupAnchorLocation) -> i32 {
    use items::PopupAnchorLocation as L;
    match location {
        L::Center => 0,
        L::Top => QT_TOP_EDGE,
        L::Bottom => QT_BOTTOM_EDGE,
        L::Left => QT_LEFT_EDGE,
        L::Right => QT_RIGHT_EDGE,
        L::BottomLeft => QT_BOTTOM_EDGE | QT_LEFT_EDGE,
        L::TopRight => QT_TOP_EDGE | QT_RIGHT_EDGE,
        L::BottomRight => QT_BOTTOM_EDGE | QT_RIGHT_EDGE,
        L::TopLeft | _ => QT_TOP_EDGE | QT_LEFT_EDGE,
    }
}

fn gravity_to_qt_edges(gravity: items::PopupGravity) -> i32 {
    use items::PopupGravity as G;
    match gravity {
        G::Center => 0,
        G::Top => QT_TOP_EDGE,
        G::Bottom => QT_BOTTOM_EDGE,
        G::Left => QT_LEFT_EDGE,
        G::Right => QT_RIGHT_EDGE,
        G::TopLeft => QT_TOP_EDGE | QT_LEFT_EDGE,
        G::BottomLeft => QT_BOTTOM_EDGE | QT_LEFT_EDGE,
        G::TopRight => QT_TOP_EDGE | QT_RIGHT_EDGE,
        G::BottomRight | _ => QT_BOTTOM_EDGE | QT_RIGHT_EDGE,
    }
}

/// Returns the `xdg_positioner.constraint_adjustment` bit mask.
fn constraint_adjustment_to_xdg(
    x: &items::PopupConstraintAdjustment,
    y: &items::PopupConstraintAdjustment,
) -> u32 {
    (x.slide as u32)
        | (y.slide as u32) << 1
        | (x.flip as u32) << 2
        | (y.flip as u32) << 3
        | (x.resize as u32) << 4
        | (y.resize as u32) << 5
}

impl WindowAdapterInternal for QtWindow {
    fn start_drag(&self, request: &DragRequest) -> bool {
        let widget_ptr = self.widget_ptr();

        let has_text = request.data().has_plain_text();
        let text: qttypes::QString =
            request.data().plain_text().map(|s| s.as_str().into()).unwrap_or_default();

        let has_image = request.data().has_image();
        let payload_pixmap = request
            .data()
            .image()
            .ok()
            .and_then(|img| image_to_pixmap(<&ImageInner>::from(&img), None))
            .unwrap_or_default();

        let files: qttypes::QStringList = request
            .data()
            .file_paths()
            .map(|paths| {
                paths.map(|p| qttypes::QString::from(p.to_string_lossy().as_ref())).collect()
            })
            .unwrap_or_default();

        let drag_pixmap =
            image_to_pixmap(<&ImageInner>::from(request.drag_image()), None).unwrap_or_default();
        let offset = request.drag_image_offset();
        let offset_x = offset.x;
        let offset_y = offset.y;

        let allowed = request.allowed_actions();
        let allow_copy = allowed.copy;
        let allow_move = allowed.move_;
        let allow_link = allowed.link;
        // With no modifier held, the proposed action is the first allowed of move, copy, link.
        let default_action = slint_drag_action_to_qt(i_slint_core::items::compute_proposed_action(
            Default::default(),
            allowed,
        ));

        // QDrag::exec runs a nested event loop, so defer it to a queued event (as win32 does)
        // rather than running it inside this input-handling call; report the action when it ends.
        cpp! {unsafe [
            widget_ptr as "SlintWidget*",
            has_text as "bool",
            text as "QString",
            has_image as "bool",
            payload_pixmap as "QPixmap",
            files as "QStringList",
            drag_pixmap as "QPixmap",
            offset_x as "int",
            offset_y as "int",
            allow_copy as "bool",
            allow_move as "bool",
            allow_link as "bool",
            default_action as "uint32_t"
        ] {
            QMetaObject::invokeMethod(widget_ptr, [=]() {
                QMimeData *mime = new QMimeData();
                if (has_text) {
                    mime->setText(text);
                }
                if (has_image) {
                    mime->setImageData(payload_pixmap.toImage());
                }
                if (!files.isEmpty()) {
                    QList<QUrl> urls;
                    for (const QString &path : files) {
                        urls.append(QUrl::fromLocalFile(path));
                    }
                    mime->setUrls(urls);
                }
                QDrag *qdrag = new QDrag(widget_ptr);
                qdrag->setMimeData(mime);
                if (!drag_pixmap.isNull()) {
                    qdrag->setPixmap(drag_pixmap);
                    qdrag->setHotSpot(QPoint(offset_x, offset_y));
                }
                Qt::DropActions actions = Qt::IgnoreAction;
                if (allow_copy) actions |= Qt::CopyAction;
                if (allow_move) actions |= Qt::MoveAction;
                if (allow_link) actions |= Qt::LinkAction;
                QPointer<SlintWidget> widget = widget_ptr;
                uint32_t performed = static_cast<uint32_t>(
                    qdrag->exec(actions, static_cast<Qt::DropAction>(default_action)));
                if (!widget || !widget->rust_window)
                    return;
                void *rust_window = widget->rust_window;
                rust!(Slint_reportDragFinished [
                    rust_window: *const QtWindow as "void*",
                    performed: u32 as "uint32_t"
                ] {
                    let rust_window = unsafe { QtWindow::from_widget(rust_window) };
                    WindowInner::from_pub(&rust_window.window)
                        .report_drag_finished(qt_drop_action_to_slint(performed));
                });
            }, Qt::QueuedConnection);
        }};
        true
    }

    fn start_window_move(&self) {
        let widget_ptr = self.widget_ptr();
        cpp! {unsafe [widget_ptr as "QWidget*"] {
            if (QWindow *window = widget_ptr->window()->windowHandle()) {
                window->startSystemMove();
            }
        }}
    }

    fn register_item_tree(&self, _: ItemTreeRefPin) {
        self.tree_structure_changed.replace(true);
    }

    fn unregister_item_tree(
        &self,
        _component: ItemTreeRef,
        _: &mut dyn Iterator<Item = Pin<ItemRef<'_>>>,
    ) {
        self.tree_structure_changed.replace(true);
    }

    fn create_child_window_adapter(
        &self,
        window_kind: WindowKind,
    ) -> Option<Rc<dyn WindowAdapter>> {
        let child_window = QtWindow::new();
        let child_ptr = child_window.widget_ptr();
        let parent_ptr = self.widget_ptr();

        let window_kind = match window_kind {
            WindowKind::Popup => Qt_WindowType_Popup,
            WindowKind::ToolTip => Qt_WindowType_ToolTip,
            WindowKind::Menu => Qt_WindowType_Popup,
        };
        cpp! {unsafe [parent_ptr as "QWidget*", child_ptr as "QWidget*", window_kind as "Qt::WindowType"] {
            auto type = window_kind;
            // A Wayland popup grab needs the serial of a press. Without one, Qt's xdg-shell
            // plugin or the compositor closes a Qt::Popup right away. A Qt::ToolTip becomes an
            // xdg_popup without a grab.
            if (type == Qt::Popup && !g_receivedInputPress
                    && QGuiApplication::platformName().startsWith(QLatin1String("wayland")))
                type = Qt::ToolTip;
            child_ptr->setParent(parent_ptr, type);
        }};
        Some(child_window as _)
    }

    fn set_mouse_cursor(&self, cursor: MouseCursorInner) -> MouseCursorHandling {
        let widget_ptr = self.widget_ptr();
        match cursor {
            MouseCursorInner::CustomMouseCursor { image, hotspot_x, hotspot_y } => {
                let source_size = image.size();
                let image_inner: &ImageInner = (&image).into();
                // Rasterize scalable sources at scale_factor so SVG cursors are crisp on high-DPI.
                let target_size = LogicalSize::from_untyped(source_size.cast())
                    * ScaleFactor::new(self.window.scale_factor());
                let pixmap_size = image_inner.is_svg().then(|| target_size.cast());
                let pixmap: qttypes::QPixmap =
                    image_to_pixmap(image_inner, pixmap_size).unwrap_or_default();
                // Map the hotspot into the rendered pixmap and clamp it inside (QCursor would
                // otherwise center a negative).
                let rendered = pixmap.size();
                let hotspot_x = scaled_hotspot(hotspot_x, source_size.width, rendered.width) as i32;
                let hotspot_y =
                    scaled_hotspot(hotspot_y, source_size.height, rendered.height) as i32;
                cpp! {unsafe [widget_ptr as "QWidget*", pixmap as "QPixmap", hotspot_x as "int", hotspot_y as "int"] {
                    widget_ptr->setCursor(QCursor{pixmap, hotspot_x, hotspot_y});
                }};
            }
            MouseCursorInner::BuiltIn(cursor) => {
                //unidirectional resize cursors are replaced with bidirectional ones
                let cursor_shape = match cursor {
                    BuiltInMouseCursor::Default => key_generated::Qt_CursorShape_ArrowCursor,
                    BuiltInMouseCursor::None => key_generated::Qt_CursorShape_BlankCursor,
                    BuiltInMouseCursor::Help => key_generated::Qt_CursorShape_WhatsThisCursor,
                    BuiltInMouseCursor::Pointer => key_generated::Qt_CursorShape_PointingHandCursor,
                    BuiltInMouseCursor::Progress => key_generated::Qt_CursorShape_BusyCursor,
                    BuiltInMouseCursor::Wait => key_generated::Qt_CursorShape_WaitCursor,
                    BuiltInMouseCursor::Crosshair => key_generated::Qt_CursorShape_CrossCursor,
                    BuiltInMouseCursor::Text => key_generated::Qt_CursorShape_IBeamCursor,
                    BuiltInMouseCursor::Alias => key_generated::Qt_CursorShape_DragLinkCursor,
                    BuiltInMouseCursor::Copy => key_generated::Qt_CursorShape_DragCopyCursor,
                    BuiltInMouseCursor::Move => key_generated::Qt_CursorShape_DragMoveCursor,
                    BuiltInMouseCursor::NoDrop => key_generated::Qt_CursorShape_ForbiddenCursor,
                    BuiltInMouseCursor::NotAllowed => key_generated::Qt_CursorShape_ForbiddenCursor,
                    BuiltInMouseCursor::Grab => key_generated::Qt_CursorShape_OpenHandCursor,
                    BuiltInMouseCursor::Grabbing => key_generated::Qt_CursorShape_ClosedHandCursor,
                    BuiltInMouseCursor::ColResize => key_generated::Qt_CursorShape_SplitHCursor,
                    BuiltInMouseCursor::RowResize => key_generated::Qt_CursorShape_SplitVCursor,
                    BuiltInMouseCursor::NResize => key_generated::Qt_CursorShape_SizeVerCursor,
                    BuiltInMouseCursor::EResize => key_generated::Qt_CursorShape_SizeHorCursor,
                    BuiltInMouseCursor::SResize => key_generated::Qt_CursorShape_SizeVerCursor,
                    BuiltInMouseCursor::WResize => key_generated::Qt_CursorShape_SizeHorCursor,
                    BuiltInMouseCursor::NeResize => key_generated::Qt_CursorShape_SizeBDiagCursor,
                    BuiltInMouseCursor::NwResize => key_generated::Qt_CursorShape_SizeFDiagCursor,
                    BuiltInMouseCursor::SeResize => key_generated::Qt_CursorShape_SizeFDiagCursor,
                    BuiltInMouseCursor::SwResize => key_generated::Qt_CursorShape_SizeBDiagCursor,
                    BuiltInMouseCursor::EwResize => key_generated::Qt_CursorShape_SizeHorCursor,
                    BuiltInMouseCursor::NsResize => key_generated::Qt_CursorShape_SizeVerCursor,
                    BuiltInMouseCursor::NeswResize => key_generated::Qt_CursorShape_SizeBDiagCursor,
                    BuiltInMouseCursor::NwseResize => key_generated::Qt_CursorShape_SizeFDiagCursor,
                    _ => key_generated::Qt_CursorShape_ArrowCursor,
                };
                cpp! {unsafe [widget_ptr as "QWidget*", cursor_shape as "Qt::CursorShape"] {
                    widget_ptr->setCursor(QCursor{cursor_shape});
                }};
            }
            _ => {}
        }
        MouseCursorHandling::Platform
    }

    fn input_method_request(&self, request: i_slint_core::window::InputMethodRequest) {
        let widget_ptr = self.widget_ptr();
        let props = match request {
            i_slint_core::window::InputMethodRequest::Enable(props) => {
                cpp! {unsafe [widget_ptr as "QWidget*"] {
                    QGuiApplication::inputMethod()->reset();
                    widget_ptr->setAttribute(Qt::WA_InputMethodEnabled, true);
                }};
                props
            }
            i_slint_core::window::InputMethodRequest::Disable => {
                cpp! {unsafe [widget_ptr as "SlintWidget*"] {
                    widget_ptr->ime_text = "";
                    widget_ptr->ime_cursor = 0;
                    widget_ptr->ime_anchor = 0;
                    widget_ptr->setAttribute(Qt::WA_InputMethodEnabled, false);
                }};
                return;
            }
            i_slint_core::window::InputMethodRequest::Update(props) => props,
            _ => return,
        };

        let rect = qttypes::QRectF {
            x: props.cursor_rect_origin.x as _,
            y: props.cursor_rect_origin.y as _,
            width: props.cursor_rect_size.width as _,
            height: props.cursor_rect_size.height as _,
        };
        let cursor: i32 = i_slint_common::unicode_utils::byte_offset_to_utf16_offset(
            &props.text,
            props.cursor_position,
        ) as _;
        let anchor: i32 = props.anchor_position.map_or(cursor, |a| {
            i_slint_common::unicode_utils::byte_offset_to_utf16_offset(&props.text, a) as _
        });
        let text: qttypes::QString = props.text.as_str().into();
        cpp! {unsafe [widget_ptr as "SlintWidget*", rect as "QRectF", cursor as "int", anchor as "int", text as "QString"]  {
            widget_ptr->ime_position = rect.toRect();
            widget_ptr->ime_text = text;
            widget_ptr->ime_cursor = cursor;
            widget_ptr->ime_anchor = anchor;
            QGuiApplication::inputMethod()->update(Qt::ImQueryInput);
        }};
    }

    fn handle_focus_change(&self, _old: Option<ItemRc>, new: Option<ItemRc>) {
        let widget_ptr = self.widget_ptr();
        if let Some(ai) = accessible_item(new) {
            let item = &ai;
            cpp! {unsafe [widget_ptr as "QWidget*", item as "void*"] {
                auto accessible = QAccessible::queryAccessibleInterface(widget_ptr);
                if (auto slint_accessible = dynamic_cast<Slint_accessible*>(accessible)) {
                    slint_accessible->clearFocus();
                    slint_accessible->focusItem(item);
                }
            }};
        }
    }

    fn bring_to_front(&self) -> Result<(), i_slint_core::platform::PlatformError> {
        let widget_ptr = self.widget_ptr();
        cpp! {unsafe [widget_ptr as "QWidget*"] {
            widget_ptr->raise();
            widget_ptr->activateWindow();
        }};
        Ok(())
    }

    fn show_with_options(
        &self,
        options: &i_slint_core::api::WindowOptions,
    ) -> Result<(), PlatformError> {
        let widget_ptr = self.widget_ptr();
        if let Some(parent) = options.parent() {
            let parent_widget_ptr = crate::QtWidgetAccessor::qt_widget_ptr(parent.window())
                .ok_or(PlatformError::Unsupported)?;
            // A transient parent keeps the widget a top-level window, with its own window flags
            // and screen coordinates, unlike QWidget::setParent().
            cpp!(unsafe [widget_ptr as "QWidget*", parent_widget_ptr as "QWidget*"] {
                // winId() creates the native windows, and with them the QWindows.
                widget_ptr->winId();
                QWidget *parent = parent_widget_ptr->window();
                parent->winId();
                widget_ptr->windowHandle()->setTransientParent(parent->windowHandle());
            });
        }
        self.set_visible(true)
    }
}

impl i_slint_core::renderer::RendererSealed for QtWindow {
    fn text_layout_cache(&self) -> Option<&sharedparley::TextLayoutCache> {
        Some(&self.text_layout_cache)
    }

    fn free_graphics_resources(
        &self,
        component: ItemTreeRef,
        _items: &mut dyn Iterator<Item = Pin<i_slint_core::items::ItemRef<'_>>>,
    ) {
        // Invalidate caches:
        self.cache.component_destroyed(component);
        self.text_layout_cache.component_destroyed(component);
    }

    fn set_window_adapter(&self, _window_adapter: &Rc<dyn WindowAdapter>) {
        // No-op because QtWindow is also the WindowAdapter
    }

    fn window_adapter(&self) -> Option<Rc<dyn WindowAdapter>> {
        Some(WindowInner::from_pub(&self.window).window_adapter())
    }

    fn take_snapshot(&self) -> Result<SharedPixelBuffer<Rgba8Pixel>, PlatformError> {
        let widget_ptr = self.widget_ptr();
        let image = cpp! {unsafe [widget_ptr as "QWidget*"] -> qttypes::QImage as "QImage" {
            return widget_ptr->grab().toImage();
        }};
        qimage_to_shared_pixel_buffer(image).ok_or_else(|| "widget has zero size".into())
    }

    fn supports_transformations(&self) -> bool {
        true
    }
}

fn accessible_item(item: Option<ItemRc>) -> Option<ItemRc> {
    let mut current = item;
    while let Some(c) = current {
        if c.is_accessible() {
            return Some(c);
        } else {
            current = c.parent_item(ParentItemTraversalMode::StopAtPopups);
        }
    }
    None
}

thread_local! {
    // FIXME: currently the window are never removed
    static ALL_WINDOWS: RefCell<Vec<Weak<QtWindow>>> = Default::default();
}

/// Called by C++'s TimerHandler::timerEvent, or every time a timer might have been started
pub(crate) fn timer_event() {
    let Some(ctx) = crate::context() else { return };
    ctx.update_timers_and_animations();
    if let Some(timeout) = ctx.duration_until_next_timer_update() {
        let timeout = timeout.as_millis() as i32;
        cpp! { unsafe [timeout as "int"] {
            ensure_initialized(true);
            TimerHandler::instance().timer.start(timeout, &TimerHandler::instance());
        }}
    }
}

mod key_codes {
    macro_rules! define_qt_key_to_string_fn {
        ($($char:literal # $name:ident # $($shifted:ident)? $(=> $($_muda:ident)? # $($qt:ident)|* # $($winit:ident $(($_pos:ident))?)|* # $($_xkb:ident)|* )? ;)*) => {
            use crate::key_generated;
            pub fn qt_key_to_string(key: key_generated::Qt_Key) -> Option<i_slint_core::SharedString> {

                let char = match(key) {
                    $($($(key_generated::$qt => $char,)*)?)*
                    _ => return None,
                };
                Some(char.into())
            }
        };
    }

    i_slint_common::for_each_keys!(define_qt_key_to_string_fn);
}

fn qt_key_to_string(key: key_generated::Qt_Key, event_text: String) -> SharedString {
    // First try to see if we received one of the non-ascii keys that we have
    // a special representation for. If that fails, try to use the provided
    // text. If that's empty, then try to see if the provided key has an ascii
    // representation. The last step is needed because modifiers may result in
    // the text to be empty otherwise, for example Ctrl+C.
    if let Some(special_key_code) = key_codes::qt_key_to_string(key) {
        return special_key_code;
    };

    // On Windows, X11 and Wayland, Ctrl+C for example sends a terminal control character,
    // which we choose not to supply to the application. Instead we fall through to translating
    // the supplied key code.
    if !event_text.is_empty() && !event_text.chars().any(|ch| ch.is_control()) {
        return event_text.into();
    }

    match key {
        key_generated::Qt_Key_Key_Space => " ",
        key_generated::Qt_Key_Key_Exclam => "!",
        key_generated::Qt_Key_Key_QuoteDbl => "\"",
        key_generated::Qt_Key_Key_NumberSign => "#",
        key_generated::Qt_Key_Key_Dollar => "$",
        key_generated::Qt_Key_Key_Percent => "%",
        key_generated::Qt_Key_Key_Ampersand => "&",
        key_generated::Qt_Key_Key_Apostrophe => "'",
        key_generated::Qt_Key_Key_ParenLeft => "(",
        key_generated::Qt_Key_Key_ParenRight => ")",
        key_generated::Qt_Key_Key_Asterisk => "*",
        key_generated::Qt_Key_Key_Plus => "+",
        key_generated::Qt_Key_Key_Comma => ",",
        key_generated::Qt_Key_Key_Minus => "-",
        key_generated::Qt_Key_Key_Period => ".",
        key_generated::Qt_Key_Key_Slash => "/",
        key_generated::Qt_Key_Key_0 => "0",
        key_generated::Qt_Key_Key_1 => "1",
        key_generated::Qt_Key_Key_2 => "2",
        key_generated::Qt_Key_Key_3 => "3",
        key_generated::Qt_Key_Key_4 => "4",
        key_generated::Qt_Key_Key_5 => "5",
        key_generated::Qt_Key_Key_6 => "6",
        key_generated::Qt_Key_Key_7 => "7",
        key_generated::Qt_Key_Key_8 => "8",
        key_generated::Qt_Key_Key_9 => "9",
        key_generated::Qt_Key_Key_Colon => ":",
        key_generated::Qt_Key_Key_Semicolon => ";",
        key_generated::Qt_Key_Key_Less => "<",
        key_generated::Qt_Key_Key_Equal => "=",
        key_generated::Qt_Key_Key_Greater => ">",
        key_generated::Qt_Key_Key_Question => "?",
        key_generated::Qt_Key_Key_At => "@",
        key_generated::Qt_Key_Key_A => "a",
        key_generated::Qt_Key_Key_B => "b",
        key_generated::Qt_Key_Key_C => "c",
        key_generated::Qt_Key_Key_D => "d",
        key_generated::Qt_Key_Key_E => "e",
        key_generated::Qt_Key_Key_F => "f",
        key_generated::Qt_Key_Key_G => "g",
        key_generated::Qt_Key_Key_H => "h",
        key_generated::Qt_Key_Key_I => "i",
        key_generated::Qt_Key_Key_J => "j",
        key_generated::Qt_Key_Key_K => "k",
        key_generated::Qt_Key_Key_L => "l",
        key_generated::Qt_Key_Key_M => "m",
        key_generated::Qt_Key_Key_N => "n",
        key_generated::Qt_Key_Key_O => "o",
        key_generated::Qt_Key_Key_P => "p",
        key_generated::Qt_Key_Key_Q => "q",
        key_generated::Qt_Key_Key_R => "r",
        key_generated::Qt_Key_Key_S => "s",
        key_generated::Qt_Key_Key_T => "t",
        key_generated::Qt_Key_Key_U => "u",
        key_generated::Qt_Key_Key_V => "v",
        key_generated::Qt_Key_Key_W => "w",
        key_generated::Qt_Key_Key_X => "x",
        key_generated::Qt_Key_Key_Y => "y",
        key_generated::Qt_Key_Key_Z => "z",
        key_generated::Qt_Key_Key_BracketLeft => "[",
        key_generated::Qt_Key_Key_Backslash => "\\",
        key_generated::Qt_Key_Key_BracketRight => "]",
        key_generated::Qt_Key_Key_AsciiCircum => "^",
        key_generated::Qt_Key_Key_Underscore => "_",
        key_generated::Qt_Key_Key_QuoteLeft => "`",
        key_generated::Qt_Key_Key_BraceLeft => "{",
        key_generated::Qt_Key_Key_Bar => "|",
        key_generated::Qt_Key_Key_BraceRight => "}",
        key_generated::Qt_Key_Key_AsciiTilde => "~",
        _ => "",
    }
    .into()
}

pub(crate) mod ffi {
    use std::ffi::c_void;

    use super::QtWindow;

    #[unsafe(no_mangle)]
    pub extern "C" fn slint_qt_get_widget(
        window_adapter: &i_slint_core::window::WindowAdapterRc,
    ) -> *mut c_void {
        window_adapter
            .internal(i_slint_core::InternalToken)
            .and_then(|wa| <dyn std::any::Any>::downcast_ref(wa))
            .map_or(std::ptr::null_mut(), |win: &QtWindow| {
                win.widget_ptr().cast::<c_void>().as_ptr()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Inter, Slint's embedded fallback font, is a variable font whose named instances run
    /// from Thin to Black. Loaded straight from its bytes, Qt 6.7 and later select the first
    /// named instance: `QFreeTypeFontDatabase::fontEngine(const QByteArray &, …)` calls
    /// `QFontEngineFT::create(…, int instanceIndex = 0)`, and `QFreetypeFace::getFace`
    /// treats any index of 0 or more as a named instance (`FT_Set_Named_Instance(face,
    /// instanceIndex + 1)`). The cache must hand out the font's default instance instead.
    #[test]
    fn variable_font_without_variations_is_its_default_instance() {
        // QApplication, for the font database.
        let _backend = crate::Backend::new();
        let data: &'static [u8] =
            include_bytes!("../../common/sharedfontique/Inter-VariableFont.ttf");
        let font = parley::FontData::new(fontique::Blob::new(std::sync::Arc::new(data)), 0);

        // What Qt makes of the bytes on their own: the control this test is built on.
        let mut raw = QRawFont::default();
        raw.load_from_data(data, 16.0);
        assert!(raw.is_valid());
        assert!(raw.is_variable(), "the embedded font is not variable; pick another");
        eprintln!("QRawFont::loadFromData: {} {}", raw.style_name(), raw.weight());

        let got = FONT_CACHE
            .with(|cache| {
                cache.borrow_mut().font_with_variations(
                    &font,
                    16.0,
                    &fontique::Synthesis::default(),
                )
            })
            .expect("the embedded font loads");
        let normal_weight = cpp! { unsafe [] -> i32 as "int" {
            return QFont::Normal;
        }};
        assert_eq!(
            (got.style_name().as_str(), got.weight()),
            ("Regular", normal_weight),
            "a variable font with no variations must be its default instance"
        );
    }
}
