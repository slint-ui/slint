// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

// The macros come from Arduino, Qt, windows.h, Objective-C, and X11.
// Applications may include those before Slint, so neither the Slint headers
// nor the generated code may use these names.
// X11's `Bool`, `None`, `FocusIn`, `FocusOut`, and `Unsorted` are missing
// because they clash with Slint enum values.

#define F(...) ERROR_MACRO_F_FROM_ARDUINO !
#define HIGH ERROR_MACRO_HIGH_FROM_ARDUINO !
#define LOW ERROR_MACRO_LOW_FROM_ARDUINO !
#define INPUT ERROR_MACRO_INPUT_FROM_ARDUINO !
#define OUTPUT ERROR_MACRO_OUTPUT_FROM_ARDUINO !
#define PI ERROR_MACRO_PI_FROM_ARDUINO !
#define DEFAULT ERROR_MACRO_DEFAULT_FROM_ARDUINO !
#define EXTERNAL ERROR_MACRO_EXTERNAL_FROM_ARDUINO !
#define CHANGE ERROR_MACRO_CHANGE_FROM_ARDUINO !
#define DISPLAY ERROR_MACRO_DISPLAY_FROM_ARDUINO !
#define constrain(...) ERROR_MACRO_constrain_FROM_ARDUINO !
#define radians(...) ERROR_MACRO_radians_FROM_ARDUINO !
#define degrees(...) ERROR_MACRO_degrees_FROM_ARDUINO !
#define sq(...) ERROR_MACRO_sq_FROM_ARDUINO !
#define bit(...) ERROR_MACRO_bit_FROM_ARDUINO !

#define signals ERROR_MACRO_signals_FROM_QT !
#define slots ERROR_MACRO_slots_FROM_QT !
#define emit ERROR_MACRO_emit_FROM_QT !
#define foreach(...) ERROR_MACRO_foreach_FROM_QT !
#define forever ERROR_MACRO_forever_FROM_QT !
#define SIGNAL(...) ERROR_MACRO_SIGNAL_FROM_QT !
#define SLOT(...) ERROR_MACRO_SLOT_FROM_QT !

#define IN ERROR_MACRO_IN_FROM_WINDOWS !
#define OUT ERROR_MACRO_OUT_FROM_WINDOWS !
#define OPTIONAL ERROR_MACRO_OPTIONAL_FROM_WINDOWS !
#define ERROR ERROR_MACRO_ERROR_FROM_WINDOWS !
#define DELETE ERROR_MACRO_DELETE_FROM_WINDOWS !
#define TRANSPARENT ERROR_MACRO_TRANSPARENT_FROM_WINDOWS !
#define OPAQUE ERROR_MACRO_OPAQUE_FROM_WINDOWS !
#define ABSOLUTE ERROR_MACRO_ABSOLUTE_FROM_WINDOWS !
#define RELATIVE ERROR_MACRO_RELATIVE_FROM_WINDOWS !
#define TRUE ERROR_MACRO_TRUE_FROM_WINDOWS !
#define FALSE ERROR_MACRO_FALSE_FROM_WINDOWS !
#define near ERROR_MACRO_near_FROM_WINDOWS !
#define far ERROR_MACRO_far_FROM_WINDOWS !
#define small ERROR_MACRO_small_FROM_WINDOWS !
#define interface ERROR_MACRO_interface_FROM_WINDOWS !
#define RGB(...) ERROR_MACRO_RGB_FROM_WINDOWS !
#define CreateWindow ERROR_MACRO_CreateWindow_FROM_WINDOWS !
#define GetObject ERROR_MACRO_GetObject_FROM_WINDOWS !

#define YES ERROR_MACRO_YES_FROM_OBJC !
#define NO ERROR_MACRO_NO_FROM_OBJC !
#define nil ERROR_MACRO_nil_FROM_OBJC !

#define Status ERROR_MACRO_Status_FROM_X11 !
#define True ERROR_MACRO_True_FROM_X11 !
#define False ERROR_MACRO_False_FROM_X11 !
#define Always ERROR_MACRO_Always_FROM_X11 !
#define Success ERROR_MACRO_Success_FROM_X11 !
#define KeyPress ERROR_MACRO_KeyPress_FROM_X11 !
#define KeyRelease ERROR_MACRO_KeyRelease_FROM_X11 !
#define CursorShape ERROR_MACRO_CursorShape_FROM_X11 !

#include <array>
#include <limits>
#include <slint.h>
#include <slint-platform.h>
#ifdef SLINT_FEATURE_LIVE_PREVIEW
#    include <private/slint_live_preview.h>
#endif
#include <assert.h>
#include <cmath>
#include <iostream>
#include <private/slint_tests_helpers.h>
