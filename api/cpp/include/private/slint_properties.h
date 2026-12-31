// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-4.0

#pragma once
#include <string_view>
#include <memory>

namespace slint::cbindgen_private {
struct PropertyAnimation;
}

#include "private/slint_properties_internal.h"
#include "private/slint_builtin_structs_internal.h"

namespace slint::private_api {

using cbindgen_private::StateInfo;

inline void slint_property_set_animated_binding_helper(
        const cbindgen_private::PropertyHandleOpaque *handle, void (*binding)(void *, int *),
        void *user_data, void (*drop_user_data)(void *),
        cbindgen_private::PropertyAnimation (*transition_data)(void *, uint64_t **))
{
    cbindgen_private::slint_property_set_animated_binding_int(handle, binding, user_data,
                                                              drop_user_data, transition_data);
}

inline void slint_property_set_animated_binding_helper(
        const cbindgen_private::PropertyHandleOpaque *handle, void (*binding)(void *, float *),
        void *user_data, void (*drop_user_data)(void *),
        cbindgen_private::PropertyAnimation (*transition_data)(void *, uint64_t **))
{
    cbindgen_private::slint_property_set_animated_binding_float(handle, binding, user_data,
                                                                drop_user_data, transition_data);
}

inline void slint_property_set_animated_binding_helper(
        const cbindgen_private::PropertyHandleOpaque *handle, void (*binding)(void *, Color *),
        void *user_data, void (*drop_user_data)(void *),
        cbindgen_private::PropertyAnimation (*transition_data)(void *, uint64_t **))
{
    cbindgen_private::slint_property_set_animated_binding_color(handle, binding, user_data,
                                                                drop_user_data, transition_data);
}

inline void slint_property_set_animated_binding_helper(
        const cbindgen_private::PropertyHandleOpaque *handle, void (*binding)(void *, Brush *),
        void *user_data, void (*drop_user_data)(void *),
        cbindgen_private::PropertyAnimation (*transition_data)(void *, uint64_t **))
{
    cbindgen_private::slint_property_set_animated_binding_brush(handle, binding, user_data,
                                                                drop_user_data, transition_data);
}

template<typename T>
struct Property
{
    Property() { cbindgen_private::slint_property_init(&inner); }
    ~Property() { cbindgen_private::slint_property_drop(&inner); }
    Property(const Property &) = delete;
    Property(Property &&) = delete;
    Property &operator=(const Property &) = delete;
    explicit Property(const T &value) : value(value)
    {
        cbindgen_private::slint_property_init(&inner);
    }

    /* Should it be implicit?
    void operator=(const T &value) {
        set(value);
    }*/

    void set(const T &value) const
    {
        if ((reinterpret_cast<uintptr_t>(inner._0) & 0b10) == 0b10 || this->value != value) {
            this->value = value;
            cbindgen_private::slint_property_set_changed(&inner, &this->value);
        }
    }

    const T &get() const
    {
        cbindgen_private::slint_property_update(&inner, &value);
        return value;
    }

    /// Register this property as a dependency of the current tracking scope
    /// without evaluating any binding.
    void register_as_dependency() const
    {
        cbindgen_private::slint_property_register_as_dependency(&inner);
    }

    template<typename Functor>
    void set_binding(Functor binding) const
    {
        cbindgen_private::slint_property_set_binding(
                &inner,
                [](void *user_data, void *value) {
                    *reinterpret_cast<T *>(value) = (*reinterpret_cast<Functor *>(user_data))();
                },
                new Functor(binding),
                [](void *user_data) { delete reinterpret_cast<Functor *>(user_data); }, nullptr,
                nullptr);
    }

    inline void set_animated_value(const T &value,
                                   const cbindgen_private::PropertyAnimation &animation_data) const;

    template<typename F, typename Trans>
    inline void set_animated_binding(F binding, Trans animation) const
    {
        struct UserData
        {
            F binding;
            Trans animation;
        };
        private_api::slint_property_set_animated_binding_helper(
                &inner,
                [](void *user_data, T *value) {
                    *reinterpret_cast<T *>(value) =
                            reinterpret_cast<UserData *>(user_data)->binding();
                },
                new UserData { binding, animation },
                [](void *user_data) { delete reinterpret_cast<UserData *>(user_data); },
                [](void *user_data, uint64_t **instant) {
                    return reinterpret_cast<UserData *>(user_data)->animation(instant);
                });
    }

    bool is_dirty() const { return cbindgen_private::slint_property_is_dirty(&inner); }
    void mark_dirty() const { cbindgen_private::slint_property_mark_dirty(&inner); }

    static void link_two_way(const Property<T> *p1, const Property<T> *p2)
    {
        auto common1 = TwoWayBinding::common_of(p1);
        auto common2 = TwoWayBinding::common_of(p2);
        if (common1 && common1 == common2) {
            return;
        }
        const Property<T> *p2_end = common2 ? common2.get() : p2;
        bool p2_wins = (reinterpret_cast<uintptr_t>(p2_end->inner._0) & 0b10) == 0b10;
        if (!common1 || p2_wins) {
            const Property<T> *p1_end = common1 ? common1.get() : p1;
            TwoWayBinding::link(p1_end,
                                common2 ? std::move(common2) : TwoWayBinding::make_common(p2));
            return;
        }
        common1->set(p2_end->get());
        TwoWayBinding::link(p2_end, std::move(common1));
    }

    template<typename T2, typename M1, typename M2>
    static void link_two_way_with_map(const Property<T> *prop1, const Property<T2> *prop2, M1 map1,
                                      M2 map2)
    {
        auto common_property = TwoWayBinding::common_of(prop1);
        if (!common_property) {
            common_property = TwoWayBinding::make_common(prop1);
        }

        using MapBinding = TwoWayBindingWithMap<T2>;
        if (MapBinding::is_mapped_to(prop2, common_property)) {
            return;
        }

        struct TypedMapBinding
        {
            MapBinding header;
            M1 map_to;
            M2 map_from;
            static TypedMapBinding *from_user_data(void *user_data)
            {
                return reinterpret_cast<TypedMapBinding *>(user_data);
            }
        };
        auto del_fn = [](void *user_data) { delete TypedMapBinding::from_user_data(user_data); };
        auto intercept_fn = [](void *user_data, const void *value) {
            auto self = TypedMapBinding::from_user_data(user_data);
            T old = self->header.common_property->get();
            self->map_from(old, *reinterpret_cast<const T2 *>(value));
            self->header.common_property->set(old);
            return true;
        };
        auto intercept_binding_fn = [](void *user_data, void *t2_binding) {
            struct BindingMapper
            {
                void *t2_binding;
                M1 map_to;
                M2 map_from;
                ~BindingMapper() { cbindgen_private::slint_property_delete_binding(t2_binding); }
                const BindingMapper &operator=(const BindingMapper &) = delete;
            };
            auto self = TypedMapBinding::from_user_data(user_data);
            cbindgen_private::slint_property_set_binding(
                    &self->header.common_property->inner,
                    [](void *user_data, void *value) {
                        auto self = reinterpret_cast<BindingMapper *>(user_data);
                        T &v = *reinterpret_cast<T *>(value);
                        T2 sub_value = self->map_to(v);
                        cbindgen_private::slint_property_evaluate_binding(self->t2_binding,
                                                                          &sub_value);
                        self->map_from(v, sub_value);
                    },
                    new BindingMapper { t2_binding, self->map_to, self->map_from },
                    [](void *user_data) { delete reinterpret_cast<BindingMapper *>(user_data); },
                    [](void *user_data, const void *value) {
                        auto self = reinterpret_cast<BindingMapper *>(user_data);
                        T2 sub_value = self->map_to(*reinterpret_cast<const T *>(value));
                        return cbindgen_private::slint_property_intercept_set_binding(
                                self->t2_binding, &sub_value);
                    },
                    nullptr);
            return true;
        };

        auto map_to_fn = [](const MapBinding *header, const T &value) {
            return reinterpret_cast<const TypedMapBinding *>(header)->map_to(value);
        };
        auto binding = new TypedMapBinding { { common_property, map_to_fn }, map1, map2 };
        cbindgen_private::slint_property_set_binding(&prop2->inner, MapBinding::call_fn, binding,
                                                     del_fn, intercept_fn, intercept_binding_fn);
    }

    /// Bind `prop` two-way to a value stored in a model row. `getter` reads
    /// the current row value (returning std::nullopt when the source is no
    /// longer alive, which keeps the previous value); `setter` writes a new
    /// value back into the row.
    template<typename Getter, typename Setter>
    static void link_two_way_to_model_data(const Property<T> *prop, Getter getter, Setter setter)
    {
        struct ModelTwoWayBinding
        {
            Getter getter;
            Setter setter;
        };
        cbindgen_private::slint_property_set_binding(
                &prop->inner,
                [](void *user_data, void *value) {
                    auto self = reinterpret_cast<ModelTwoWayBinding *>(user_data);
                    if (auto v = self->getter())
                        *reinterpret_cast<T *>(value) = *std::move(v);
                },
                new ModelTwoWayBinding { std::move(getter), std::move(setter) },
                [](void *user_data) { delete reinterpret_cast<ModelTwoWayBinding *>(user_data); },
                [](void *user_data, const void *value) {
                    auto self = reinterpret_cast<ModelTwoWayBinding *>(user_data);
                    self->setter(*reinterpret_cast<const T *>(value));
                    return true;
                },
                nullptr);
    }

    /// Internal (private) constructor used by link_two_way
    explicit Property(cbindgen_private::PropertyHandleOpaque inner, T value)
        : inner(inner), value(std::move(value))
    {
    }

    const T &get_internal() const { return value; }

    void set_constant() const { cbindgen_private::slint_property_set_constant(&inner); }

private:
    cbindgen_private::PropertyHandleOpaque inner;
    mutable T value {};
    template<typename F>
    friend void set_state_binding(const Property<StateInfo> &property, F binding);

    template<typename T2>
    friend struct Property;

    template<typename T2>
    struct TwoWayBindingWithMap
    {
        std::shared_ptr<Property<T>> common_property;
        T2 (*map_to)(const TwoWayBindingWithMap *self, const T &value);

        static void call_fn(void *user_data, void *value)
        {
            auto self = reinterpret_cast<TwoWayBindingWithMap *>(user_data);
            *reinterpret_cast<T2 *>(value) = self->map_to(self, self->common_property->get());
        }
        static bool is_mapped_to(const Property<T2> *p, const std::shared_ptr<Property<T>> &common)
        {
            const auto p_common = Property<T2>::TwoWayBinding::common_of(p);
            const auto mapped = reinterpret_cast<TwoWayBindingWithMap *>(
                    cbindgen_private::slint_property_binding_user_data(
                            p_common ? &p_common->inner : &p->inner, call_fn));
            return mapped
                    && (mapped->common_property == common
                        || TwoWayBinding::common_of(mapped->common_property.get()) == common);
        }
    };

    struct TwoWayBinding
    {
        std::shared_ptr<Property<T>> common_property;

        static std::shared_ptr<Property<T>> common_of(const Property<T> *p)
        {
            TwoWayBinding *last = nullptr;
            while (auto user_data =
                           cbindgen_private::slint_property_binding_user_data(&p->inner, call_fn)) {
                last = reinterpret_cast<TwoWayBinding *>(user_data);
                p = last->common_property.get();
            }
            return last ? last->common_property : nullptr;
        }
        static std::shared_ptr<Property<T>> make_common(const Property<T> *p)
        {
            auto value = p->get();
            cbindgen_private::PropertyHandleOpaque handle {};
            if ((reinterpret_cast<uintptr_t>(p->inner._0) & 0b10) == 0b10) {
                std::swap(handle, const_cast<Property<T> *>(p)->inner);
            }
            auto common = std::make_shared<Property<T>>(handle, std::move(value));
            link(p, common);
            return common;
        }
        static void link(const Property<T> *p, std::shared_ptr<Property<T>> common)
        {
            cbindgen_private::slint_property_set_binding(
                    &p->inner, call_fn, new TwoWayBinding { std::move(common) }, del_fn,
                    intercept_fn, intercept_binding_fn);
        }
        static void del_fn(void *user_data) { delete reinterpret_cast<TwoWayBinding *>(user_data); }
        static void call_fn(void *user_data, void *value)
        {
            *reinterpret_cast<T *>(value) =
                    reinterpret_cast<TwoWayBinding *>(user_data)->common_property->get();
        }
        static bool intercept_fn(void *user_data, const void *value)
        {
            reinterpret_cast<TwoWayBinding *>(user_data)->common_property->set(
                    *reinterpret_cast<const T *>(value));
            return true;
        }
        static bool intercept_binding_fn(void *user_data, void *value)
        {
            cbindgen_private::slint_property_set_binding_internal(
                    &reinterpret_cast<TwoWayBinding *>(user_data)->common_property->inner, value);
            return true;
        }
    };
};

template<>
inline void Property<int32_t>::set_animated_value(
        const int32_t &new_value, const cbindgen_private::PropertyAnimation &animation_data) const
{
    // Use get() (not the raw cached value) so the from-value reflects the binding's
    // current value even if the binding was never evaluated yet (e.g. set in `init`).
    cbindgen_private::slint_property_set_animated_value_int(&inner, get(), new_value,
                                                            &animation_data);
}

template<>
inline void
Property<float>::set_animated_value(const float &new_value,
                                    const cbindgen_private::PropertyAnimation &animation_data) const
{
    cbindgen_private::slint_property_set_animated_value_float(&inner, get(), new_value,
                                                              &animation_data);
}

template<>
inline void
Property<Color>::set_animated_value(const Color &new_value,
                                    const cbindgen_private::PropertyAnimation &animation_data) const
{
    cbindgen_private::slint_property_set_animated_value_color(&inner, get(), new_value,
                                                              &animation_data);
}

template<typename Functor>
void set_state_binding(const Property<StateInfo> &property, Functor binding)
{
    cbindgen_private::slint_property_set_state_binding(
            &property.inner,
            [](void *user_data) -> int32_t { return (*reinterpret_cast<Functor *>(user_data))(); },
            new Functor(binding),
            [](void *user_data) { delete reinterpret_cast<Functor *>(user_data); });
}

/// \private
/// Returns true if a binding or a PropertyTracker is currently being evaluated, so that
/// property accesses register dependencies. Mirrors i_slint_core's is_currently_tracking.
inline bool is_currently_tracking()
{
    return cbindgen_private::slint_property_is_currently_tracking();
}

/// PropertyTracker allows keeping track of when properties change and lazily evaluate code
/// if necessary.
/// Once constructed, you can call evaluate() with a functor that will be invoked. Any
/// Property<T> types that have their value read from within the invoked functor or any code that's
/// reached from there are added to internal book-keeping. When after returning from evaluate(),
/// any of these accessed properties change their value, the property tracker's is_dirt() function
/// will return true.
///
/// PropertyTracker instances nest, so if during the evaluation of one tracker, another tracker's
/// evaluate() function gets called and properties from within that evaluation change their value
/// later, both tracker instances will report true for is_dirty(). If you would like to disable the
/// nesting, use the evaluate_as_dependency_root() function instead.
struct PropertyTracker
{
    /// Constructs a new property tracker instance.
    PropertyTracker() { cbindgen_private::slint_property_tracker_init(&inner); }
    /// Destroys the property tracker.
    ~PropertyTracker() { cbindgen_private::slint_property_tracker_drop(&inner); }
    /// The copy constructor is intentionally deleted, property trackers cannot be copied.
    PropertyTracker(const PropertyTracker &) = delete;
    /// The assignment operator is intentionally deleted, property trackers cannot be copied.
    PropertyTracker &operator=(const PropertyTracker &) = delete;

    /// Returns true if any properties accessed during the last evaluate() call have changed their
    /// value since then.
    bool is_dirty() const { return cbindgen_private::slint_property_tracker_is_dirty(&inner); }

    /// Invokes the provided functor \a f and tracks accessed to any properties during that
    /// invocation.
    template<typename F>
    auto evaluate(const F &f) const -> std::enable_if_t<std::is_same_v<decltype(f()), void>>
    {
        cbindgen_private::slint_property_tracker_evaluate(
                &inner, [](void *f) { (*reinterpret_cast<const F *>(f))(); }, const_cast<F *>(&f));
    }

    /// Invokes the provided functor \a f and tracks accessed to any properties during that
    /// invocation. Use this overload if your functor returns a value, as evaluate() will pass it on
    /// and return it.
    template<typename F>
    auto evaluate(const F &f) const
            -> std::enable_if_t<!std::is_same_v<decltype(f()), void>, decltype(f())>
    {
        decltype(f()) result;
        this->evaluate([&] { result = f(); });
        return result;
    }

    /// Invokes the provided functor \a f and tracks accessed to any properties during that
    /// invocation.
    ///
    /// This starts a new dependency chain and if called during the evaluation of another
    /// property tracker, the outer tracker will not be notified if any accessed properties change.
    template<typename F>
    auto evaluate_as_dependency_root(const F &f) const
            -> std::enable_if_t<std::is_same_v<decltype(f()), void>>
    {
        cbindgen_private::slint_property_tracker_evaluate_as_dependency_root(
                &inner, [](void *f) { (*reinterpret_cast<const F *>(f))(); }, const_cast<F *>(&f));
    }

    /// Invokes the provided functor \a f and tracks accessed to any properties during that
    /// invocation. Use this overload if your functor returns a value, as evaluate() will pass it on
    /// and return it.
    ///
    /// This starts a new dependency chain and if called during the evaluation of another
    /// property tracker, the outer tracker will not be notified if any accessed properties change.
    template<typename F>
    auto evaluate_as_dependency_root(const F &f) const
            -> std::enable_if_t<!std::is_same_v<decltype(f()), void>, decltype(f())>
    {
        decltype(f()) result;
        this->evaluate_as_dependency_root([&] { result = f(); });
        return result;
    }

private:
    cbindgen_private::PropertyTrackerOpaque inner;
};

struct ChangeTracker
{
    ChangeTracker() { cbindgen_private::slint_change_tracker_construct(&inner); }
    ~ChangeTracker() { cbindgen_private::slint_change_tracker_drop(&inner); }
    ChangeTracker(const ChangeTracker &) = delete;
    ChangeTracker &operator=(const ChangeTracker &) = delete;

    template<typename Data, typename FnEval, typename FnNotify>
    void init(Data data, FnEval fn_eval, FnNotify fn_notify)
    {
        using Value = std::invoke_result_t<FnEval, Data>;
        struct Inner
        {
            Data data;
            FnEval fn_eval;
            FnNotify fn_notify;
            Value value;
        };
        auto data_ptr =
                new Inner { std::move(data), std::move(fn_eval), std::move(fn_notify), Value() };
        cbindgen_private::slint_change_tracker_init(
                &inner, data_ptr, [](void *d) { delete reinterpret_cast<Inner *>(d); },
                [](void *d) {
                    auto inner = reinterpret_cast<Inner *>(d);
                    auto v = inner->fn_eval(inner->data);
                    bool r = v != inner->value;
                    inner->value = v;
                    return r;
                },
                [](void *d) {
                    auto inner = reinterpret_cast<Inner *>(d);
                    inner->fn_notify(inner->data, inner->value);
                });
    }

private:
    cbindgen_private::ChangeTrackerOpaque inner;
};

} // namespace slint::private_api
