// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

#pragma once

#ifdef SLINT_ESP_TRACING

// Implemented in api/cpp/trace.rs.
extern "C" {
void slint_trace_begin(const char *name);
void slint_trace_end();
}

namespace slint_trace {

struct Span
{
    explicit Span(const char *name) { slint_trace_begin(name); }
    ~Span() { slint_trace_end(); }
};

}

#    define SLINT_TRACE_CONCAT_(a, b) a##b
#    define SLINT_TRACE_CONCAT(a, b) SLINT_TRACE_CONCAT_(a, b)
// Records a span from here to the end of the scope, shown in Tracy next to the Rust spans.
#    define SLINT_TRACE_SPAN(name)                                                                 \
        slint_trace::Span SLINT_TRACE_CONCAT(slint_trace_span_, __LINE__)(name)
#else
#    define SLINT_TRACE_SPAN(name)
#endif
