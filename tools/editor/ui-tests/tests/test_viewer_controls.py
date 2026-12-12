# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cspell:ignore getcolors

import socket
import sys

import pytest
import slint_testing
from canvas_interactions import center
from editor_sync import wait_for_source
from slint_testing import keys
from ui_assertions import expect
from ui_driver import (
    element,
    first_window,
    launch_editor,
    press_key,
    press_keys,
    press_shortcut,
    query,
    screenshot,
)


def test_viewer_transport_and_popup(
    editor_binary, editor_environment, radial_scene, tmp_path
):
    with launch_editor(editor_binary, editor_environment, radial_scene) as editor:
        wait_for_source(radial_scene, radial_scene.read_bytes())
        window = first_window(editor)
        left = slint_testing.PointerEventButton.Left
        expect(query(window, "Off")).to_be_visible()
        element(window, "Start preview").single_click(left)
        expect(query(window, "Stop preview")).to_be_visible()
        element(window, "Viewer controls").single_click(left)
        element(window, "Choose viewer").single_click(left)
        element(
            window, "Slint Viewer (local)", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        expect(query(window, "Connected")).to_be_visible()
        element(window, "Viewer controls").single_click(left)

        launcher = element(window, "Viewer controls")
        assert launcher.size.width == pytest.approx(252)
        assert launcher.size.height == pytest.approx(36)
        transport = element(window, "Stop preview")
        assert transport.absolute_position.x > center(launcher).x
        window.dispatch_event(
            slint_testing.PointerMoveEvent(center(window.root_element))
        )
        idle = screenshot(window)
        scale = idle.width / window.root_element.size.width
        bounds = launcher.absolute_rect
        popup_area = (
            round(bounds.x * scale),
            round(bounds.y * scale),
            round(center(launcher).x * scale),
            round((bounds.y + bounds.height) * scale),
        )
        window.dispatch_event(slint_testing.PointerMoveEvent(center(launcher)))
        hovered = screenshot(window)
        assert idle.crop(popup_area) != hovered.crop(popup_area)
        window.dispatch_event(slint_testing.PointerMoveEvent(center(transport)))
        transport_hovered = screenshot(window)
        assert idle.crop(popup_area) == transport_hovered.crop(popup_area)
        transport_hovered.save(tmp_path / "viewer-transport-hover.png")
        element(window, "Stop preview").single_click(left)
        expect(query(window, "Off")).to_be_visible()
        element(window, "Start preview").single_click(left)
        expect(query(window, "Connected")).to_be_visible()

        element(window, "Viewer controls").single_click(left)
        popup = element(window, "Viewer options")
        assert popup.size.width == pytest.approx(360)
        assert popup.size.height == pytest.approx(100)
        bounds = popup.absolute_rect
        arrow = element(window, id="ViewerPopup::arrow")
        assert bounds.x + bounds.width - center(arrow).x == pytest.approx(
            launcher.size.width / 2
        )
        selector = element(window, "Choose viewer")
        manager = element(
            window, "Manage devices...", role=slint_testing.AccessibleRole.Button
        )
        assert selector.size.width == manager.size.width
        assert selector.absolute_position.x == manager.absolute_position.x
        expect(
            query(window, "Viewer", role=slint_testing.AccessibleRole.Text)
        ).to_be_hidden()
        expect(query(window, "Animations")).to_be_hidden()
        expect(query(window, "Animation speed")).to_be_hidden()
        inset = selector.absolute_position.x - popup.absolute_position.x
        assert selector.size.width == pytest.approx(popup.size.width - 2 * inset)
        assert (
            selector.absolute_position.y - popup.absolute_position.y
            == pytest.approx(inset, abs=0.01)
        )
        bottom_gap = (
            popup.absolute_position.y
            + popup.size.height
            - manager.absolute_position.y
            - manager.size.height
        )
        assert bottom_gap == pytest.approx(inset, abs=0.01)
        selector.single_click(left)
        expect(
            query(
                window, "Slint Viewer (local)", role=slint_testing.AccessibleRole.Button
            )
        ).to_be_visible()
        assert popup.absolute_rect == bounds
        viewer_list = screenshot(window)
        viewer_list.save(tmp_path / "viewer-list.png")
        selected = element(
            window, "Slint Viewer (local)", role=slint_testing.AccessibleRole.Button
        )
        scale = viewer_list.width / window.root_element.size.width
        # Nested popup bounds are popup-relative, so count the selected fill in the window capture.
        colors = viewer_list.getcolors(viewer_list.width * viewer_list.height) or []
        selected_pixels = sum(
            count for count, color in colors if color == (227, 241, 252)
        )
        assert (
            selected_pixels
            >= selected.size.width * selected.size.height * scale**2 * 0.75
        )

        element(
            window, "Slint Viewer (local)", role=slint_testing.AccessibleRole.Button
        ).single_click(left)

        assert popup.absolute_rect == bounds
        screenshot(window).save(tmp_path / "viewer-controls.png")
        element(
            window, "Manage devices...", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        expect(
            query(
                window, "Close device manager", role=slint_testing.AccessibleRole.Button
            )
        ).to_be_visible()
        devices_panel = element(window, "Device manager")
        assert devices_panel.size.width == pytest.approx(360)
        assert devices_panel.absolute_position.x == pytest.approx(bounds.x)
        heading = element(window, "Devices", role=slint_testing.AccessibleRole.Text)
        assert (
            heading.absolute_position.x - devices_panel.absolute_position.x
            == pytest.approx(16)
        )
        close = element(
            window, "Close device manager", role=slint_testing.AccessibleRole.Button
        )
        assert center(heading).y == pytest.approx(center(close).y)
        assert close.size.width == close.size.height == pytest.approx(24)
        pair = element(
            window, "Pair a device", role=slint_testing.AccessibleRole.Button
        )
        assert (
            devices_panel.absolute_rect.y
            + devices_panel.size.height
            - pair.absolute_rect.y
            - pair.size.height
            == pytest.approx(16)
        )
        screenshot(window).save(tmp_path / "device-manager-saved.png")
        element(
            window, "Pair a device", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        screenshot(window).save(tmp_path / "device-manager-nearby.png")
        element(
            window, "Enter IP address...", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        expect(
            query(window, "Connect", role=slint_testing.AccessibleRole.Button)
        ).to_be_visible()
        expect(query(window, "Enter an address and port")).to_be_visible()
        assert not element(
            window, "Connect", role=slint_testing.AccessibleRole.Button
        ).accessible_enabled
        screenshot(window).save(tmp_path / "device-manager-address.png")
        with socket.socket() as unavailable:
            unavailable.bind(("127.0.0.1", 0))
            for label, value in [
                ("9000", str(unavailable.getsockname()[1])),
                ("192.168.1.42", "127.0.0.1"),
            ]:
                field = element(
                    window, label, role=slint_testing.AccessibleRole.TextInput
                )
                field.single_click(left)
                press_shortcut(window, keys.Control, "a")
                press_keys(window, value)
                press_key(window, keys.Return)
            # Wait longer than the editor's connection timeout so it can show the error.
            expect(query(window, "Couldn’t connect to this address")).to_be_visible(
                timeout=10
            )
            assert element(
                window, "Search again", role=slint_testing.AccessibleRole.Button
            ).accessible_enabled
            screenshot(window, settle=False).save(
                tmp_path / "device-manager-unreachable.png"
            )
            element(
                window, "192.168.1.42", role=slint_testing.AccessibleRole.TextInput
            ).single_click(left)
            press_shortcut(window, keys.Control, "a")
            press_key(window, keys.Backspace)
            expect(query(window, "Enter an address and port")).to_be_visible()
            assert not element(
                window, "Connect", role=slint_testing.AccessibleRole.Button
            ).accessible_enabled
        element(window, "Back", role=slint_testing.AccessibleRole.Button).single_click(
            left
        )
        expect(query(window, "Your saved viewers")).to_be_visible()
        element(
            window, "Close device manager", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        expect(
            query(
                window, "Close device manager", role=slint_testing.AccessibleRole.Button
            )
        ).to_be_hidden()


def test_connection_error_wraps_in_device_manager_and_viewer_options(
    editor_binary, editor_environment, radial_scene, tmp_path
):
    missing_port = tmp_path / ("unavailable-viewer-" * 6)
    left = slint_testing.PointerEventButton.Left
    with launch_editor(editor_binary, editor_environment, radial_scene) as editor:
        wait_for_source(radial_scene, radial_scene.read_bytes())
        window = first_window(editor)
        element(window, "Viewer controls").single_click(left)
        element(
            window, "Manage devices...", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        element(
            window, "Pair a device", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        element(
            window,
            "Add pseudo-terminal path...",
            role=slint_testing.AccessibleRole.Button,
        ).single_click(left)
        placeholder = "/dev/ttys003" if sys.platform == "darwin" else "/dev/pts/3"
        field = element(
            window, placeholder, role=slint_testing.AccessibleRole.TextInput
        )
        field.single_click(left)
        press_keys(window, str(missing_port))
        element(
            window, "Connect", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        expect(query(window, "Connection failed")).to_be_visible()
        message = element(
            window, id="ErrorNotice::message", role=slint_testing.AccessibleRole.Text
        )
        expect.poll(
            lambda: message.accessible_label.startswith(f"Cannot open {missing_port}:")
        ).to_equal(True)
        full_message = message.accessible_label
        assert message.size.height > 2 * 12
        manager = element(window, "Device manager")
        assert message.absolute_position.x >= manager.absolute_position.x
        assert (
            message.absolute_position.x + message.size.width
            <= manager.absolute_position.x + manager.size.width
        )
        screenshot(window).save(tmp_path / "device-connection-error.png")

        element(
            window, "Close device manager", role=slint_testing.AccessibleRole.Button
        ).single_click(left)
        element(window, "Viewer controls").single_click(left)
        message = element(window, full_message, role=slint_testing.AccessibleRole.Text)
        assert message.size.height > 2 * 12
        options = element(window, "Viewer options")
        assert (
            message.absolute_position.y + message.size.height
            <= options.absolute_position.y + options.size.height
        )
        screenshot(window).save(tmp_path / "viewer-connection-error.png")
