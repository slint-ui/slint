// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#pragma once
#include <optional>
#include <string_view>
#include <span>
#include "private/slint_string_internal.h"
#include "private/slint_builtin_functions.h"

namespace slint {

namespace private_api {

template<typename T>
inline cbindgen_private::Slice<T> make_slice(const T *ptr, size_t len)
{
    return cbindgen_private::Slice<T> {
        // Rust uses a NonNull, so even empty slices shouldn't use nullptr
        .ptr = ptr ? const_cast<T *>(ptr) : reinterpret_cast<T *>(sizeof(T)),
        .len = len,
    };
}

template<typename T, size_t Extent>
inline cbindgen_private::Slice<std::remove_const_t<T>> make_slice(std::span<T, Extent> span)
{
    return make_slice(span.data(), span.size());
}

inline cbindgen_private::Slice<uint8_t> string_to_slice(std::string_view str)
{
    return make_slice(reinterpret_cast<const uint8_t *>(str.data()), str.size());
}

inline std::string_view slice_to_string_view(cbindgen_private::Slice<uint8_t> str)
{
    return std::string_view(reinterpret_cast<const char *>(str.ptr), str.len);
}

}

/// A string type used by the Slint run-time.
///
/// SharedString uses implicit data sharing to make it efficient to pass around copies. When
/// copying, a reference to the data is cloned, not the data itself.
///
/// The class provides constructors from std::string_view as well as the automatic conversion to
/// a std::string_view.
///
/// For convenience, it's also possible to convert a number to a string using
/// SharedString::from_number(double).
///
/// Under the hood the string data is UTF-8 encoded and it is always terminated with a null
/// character.
/// Functions that take a `std::string_view` expect it to be UTF-8 encoded.
/// They replace invalid sequences with U+FFFD REPLACEMENT CHARACTER.
struct SharedString
{
    /// Creates an empty default constructed string.
    SharedString()
    {
        cbindgen_private::slint_shared_string_from_bytes(this, private_api::string_to_slice({}));
    }
    /// Creates a new SharedString from the string view \a s. The underlying string data
    /// is copied.
    SharedString(std::string_view s)
    {
        cbindgen_private::slint_shared_string_from_bytes(this, private_api::string_to_slice(s));
    }
    /// Creates a new SharedString from the null-terminated string pointer \a s. The underlying
    /// string data is copied. It is assumed that the string is UTF-8 encoded.
    SharedString(const char *s) : SharedString(std::string_view(s)) { }
    /// Creates a new SharedString from the null-terminated string pointer \a s. The underlying
    /// string data is copied.
    SharedString(const char8_t *s) : SharedString(reinterpret_cast<const char *>(s)) { }
    /// Creates a new SharedString from the string view \a s. The underlying string data is copied.
    SharedString(std::u8string_view s)
    {
        cbindgen_private::slint_shared_string_from_bytes(
                this,
                private_api::make_slice(reinterpret_cast<const uint8_t *>(s.data()), s.size()));
    }
    /// Creates a new SharedString from \a other.
    SharedString(const SharedString &other)
    {
        cbindgen_private::slint_shared_string_clone(this, &other);
    }
    /// Destroys this SharedString and frees the memory if this is the last instance
    /// referencing it.
    ~SharedString() { cbindgen_private::slint_shared_string_drop(this); }
    /// Assigns \a other to this string and returns a reference to this string.
    SharedString &operator=(const SharedString &other)
    {
        cbindgen_private::slint_shared_string_drop(this);
        cbindgen_private::slint_shared_string_clone(this, &other);
        return *this;
    }
    /// Assigns the string view \a s to this string and returns a reference to this string.
    /// The underlying string data is copied.  It is assumed that the string is UTF-8 encoded.
    SharedString &operator=(std::string_view s)
    {
        cbindgen_private::slint_shared_string_drop(this);
        cbindgen_private::slint_shared_string_from_bytes(this, private_api::string_to_slice(s));
        return *this;
    }
    /// Assigns null-terminated string pointer \a s to this string and returns a reference
    /// to this string. The underlying string data is copied. It is assumed that the string
    /// is UTF-8 encoded.
    SharedString &operator=(const char *s) { return *this = std::string_view(s); }

    /// Move-assigns \a other to this SharedString instance.
    SharedString &operator=(SharedString &&other)
    {
        std::swap(inner, other.inner);
        return *this;
    }

    /// Provides a view to the string data. The returned view is only valid as long as at
    /// least this SharedString exists.
    operator std::string_view() const { return cbindgen_private::slint_shared_string_bytes(this); }
    /// Provides a raw pointer to the string data. The returned pointer is only valid as long as at
    /// least this SharedString exists.
    auto data() const -> const char * { return cbindgen_private::slint_shared_string_bytes(this); }
    /// Size of the string, in bytes. This excludes the terminating null character.
    std::size_t size() const { return std::string_view(*this).size(); }

    /// Returns a pointer to the first character. It is only safe to dereference the pointer if the
    /// string contains at least one character.
    const char *begin() const { return data(); }
    /// Returns a point past the last character of the string. It is not safe to dereference the
    /// pointer, but it is suitable for comparison.
    const char *end() const
    {
        std::string_view view(*this);
        return view.data() + view.size();
    }

    /// \return true if the string contains no characters; false otherwise.
    bool empty() const { return std::string_view(*this).empty(); }

    /// \return true if the string starts with the specified prefix string; false otherwise
    bool starts_with(std::string_view prefix) const
    {
        return std::string_view(*this).substr(0, prefix.size()) == prefix;
    }

    /// \return true if the string ends with the specified prefix string; false otherwise
    bool ends_with(std::string_view prefix) const
    {
        std::string_view self_view(*this);
        return self_view.size() >= prefix.size()
                && self_view.compare(self_view.size() - prefix.size(), std::string_view::npos,
                                     prefix)
                == 0;
    }

    /// Reset to an empty string
    void clear() { *this = std::string_view("", 0); }

    /// Creates a new SharedString from the given number \a n. The string representation of the
    /// number uses a minimal formatting scheme: If \a n has no fractional part, the number will be
    /// formatted as an integer.
    ///
    /// For example:
    /// \code
    ///     auto str = slint::SharedString::from_number(42); // creates "42"
    ///     auto str2 = slint::SharedString::from_number(100.5) // creates "100.5"
    /// \endcode
    static SharedString from_number(double n) { return SharedString(n); }

    /// Returns the lowercase equivalent of this string, as a new SharedString.
    ///
    /// For example:
    /// \code
    ///     auto str = slint::SharedString("Hello");
    ///     auto str2 = str.to_lowercase(); // creates "hello"
    /// \endcode
    SharedString to_lowercase() const
    {
        return private_api::call_builtin(cbindgen_private::slint_builtin_string_to_lowercase,
                                         *this);
    }

    /// Returns the uppercase equivalent of this string, as a new SharedString.
    ///
    /// For example:
    /// \code
    ///     auto str = slint::SharedString("Hello");
    ///     auto str2 = str.to_uppercase(); // creates "HELLO"
    /// \endcode
    SharedString to_uppercase() const
    {
        return private_api::call_builtin(cbindgen_private::slint_builtin_string_to_uppercase,
                                         *this);
    }

    /// Returns true if \a a is equal to \a b; otherwise returns false.
    friend bool operator==(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) == std::string_view(b);
    }
    /// Returns true if \a a is not equal to \a b; otherwise returns false.
    friend bool operator!=(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) != std::string_view(b);
    }

    /// Returns true if \a a is lexicographically less than \a b; false otherwise.
    friend bool operator<(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) < std::string_view(b);
    }
    /// Returns true if \a a is lexicographically less or equal than \a b; false otherwise.
    friend bool operator<=(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) <= std::string_view(b);
    }
    /// Returns true if \a a is lexicographically greater than \a b; false otherwise.
    friend bool operator>(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) > std::string_view(b);
    }
    /// Returns true if \a a is lexicographically greater or equal than \a b; false otherwise.
    friend bool operator>=(const SharedString &a, const SharedString &b)
    {
        return std::string_view(a) >= std::string_view(b);
    }

    /// Writes the \a shared_string to the specified \a stream and returns a reference to the
    /// stream.
    friend std::ostream &operator<<(std::ostream &stream, const SharedString &shared_string)
    {
        return stream << std::string_view(shared_string);
    }

    /// Concatenates \a a and \a and returns the result as a new SharedString.
    friend SharedString operator+(const SharedString &a, std::string_view b)
    {
        SharedString a2 = a;
        return a2 += b;
    }
    /// Move-concatenates \a b to \a and returns a reference to \a a.
    friend SharedString operator+(SharedString &&a, std::string_view b)
    {
        a += b;
        return a;
    }
    /// Appends \a other to this string and returns a reference to this.
    SharedString &operator+=(std::string_view other)
    {
        cbindgen_private::slint_shared_string_append(this, private_api::string_to_slice(other));
        return *this;
    }

private:
    /// Use SharedString::from_number
    explicit SharedString(double n) { cbindgen_private::slint_shared_string_from_number(this, n); }
    void *inner; // opaque
};

/// Styled text that has been parsed and separated into paragraphs.
///
/// Use `StyledText::from_markdown()` or `StyledText::from_markdown_with_images()` to parse a
/// markdown string, or `StyledText::from_plain_text()` to wrap plain text without formatting.
///
/// Assign the result to a `styled-text` property in a Slint component to display it.
///
/// Copies of a StyledText share the same underlying data, so copying is cheap.
struct StyledText
{
public:
    /// Creates a default (empty) styled text.
    StyledText() { cbindgen_private::slint_styled_text_new(this); }
    /// Destroys this StyledText.
    ~StyledText() { cbindgen_private::slint_styled_text_drop(this); }

    /// Creates a new StyledText from \a other.
    StyledText(const StyledText &other) { cbindgen_private::slint_styled_text_clone(this, &other); }

    /// Assigns \a other to this styled text and returns a reference to this styled text.
    StyledText &operator=(const StyledText &other)
    {
        cbindgen_private::slint_styled_text_drop(this);
        cbindgen_private::slint_styled_text_clone(this, &other);
        return *this;
    }

    /// Move-assigns \a other to this StyledText instance.
    StyledText &operator=(StyledText &&other)
    {
        std::swap(inner, other.inner);
        return *this;
    }

    /// Returns true if \a a is equal to \a b; otherwise returns false.
    friend bool operator==(const StyledText &a, const StyledText &b)
    {
        return cbindgen_private::slint_styled_text_eq(&a, &b);
    }

#if !defined(SLINT_FEATURE_FREESTANDING) || defined(DOXYGEN)
    /// Creates styled text from plain text without applying markdown parsing.
    static StyledText from_plain_text(std::string_view text)
    {
        StyledText result;
        cbindgen_private::slint_styled_text_from_plain_text(private_api::string_to_slice(text),
                                                            &result);
        return result;
    }

    /// Parses markdown into styled text.
    /// An image shows its alt text.
    ///
    /// Returns `std::nullopt` if the markdown contains unsupported syntax.
    static std::optional<StyledText> from_markdown(std::string_view markdown)
    {
        StyledText result;
        if (cbindgen_private::slint_styled_text_from_markdown(
                    private_api::string_to_slice(markdown), &result)) {
            return result;
        }
        return std::nullopt;
    }

    /// Parses markdown into styled text, and loads its images from files under \a base_dir,
    /// which is UTF-8 encoded.
    ///
    /// The source of `![alt text](source)` is a path relative to \a base_dir.
    /// Markdown escapes and `<...>` apply to it, and there is no percent-decoding.
    ///
    /// An image shows its alt text instead when:
    ///
    /// * the source is empty, absolute, or has a URL scheme, `data:` included,
    /// * the source leaves \a base_dir through `..`, even if it comes back in,
    /// * the file is not inside \a base_dir, after following symbolic links,
    /// * the file can't be decoded as a raster image,
    /// * the file is an SVG image,
    /// * the image needs more than 512 MiB at four bytes per pixel.
    ///
    /// This function reads and decodes the files on the calling thread.
    /// It reads each file completely, and limits neither their size nor their number.
    /// Limit the size and the number of files from a source that you don't trust before you call
    /// it. A very large file can end the app. A hard link in the folder loads the file that it
    /// points to, wherever that file is. So don't use a folder where people you don't trust can
    /// create files. A file that they swap during the call can also reach outside the folder, or
    /// block the app. If files come from strangers, copy their contents into a folder that only
    /// your app can change.
    ///
    /// Returns `std::nullopt` if the markdown contains unsupported syntax, and never because of an
    /// image.
    static std::optional<StyledText> from_markdown_with_images(std::string_view markdown,
                                                               std::string_view base_dir)
    {
        StyledText result;
        if (cbindgen_private::slint_styled_text_from_markdown_with_images(
                    private_api::string_to_slice(markdown), private_api::string_to_slice(base_dir),
                    &result)) {
            return result;
        }
        return std::nullopt;
    }
#endif

private:
    void *inner;
};

}
