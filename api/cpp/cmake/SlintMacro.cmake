# Copyright © SixtyFPS GmbH <info@slint.dev>
# SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0

# cSpell: ignore AFAICT ARGN endwhile GENEX REALPATH
# Set up machinery to handle SLINT_EMBED_RESOURCES target property
# A web page or an iOS app bundle can't read files from the build machine
if(EMSCRIPTEN OR IOS)
    set(_slint_default_embed_resources embed-files)
else()
    set(_slint_default_embed_resources as-absolute-path)
endif()
set(DEFAULT_SLINT_EMBED_RESOURCES ${_slint_default_embed_resources} CACHE STRING
    "The default resource embedding option to pass to the Slint compiler")
set_property(CACHE DEFAULT_SLINT_EMBED_RESOURCES PROPERTY STRINGS
    "as-absolute-path" "embed-files" "embed-for-software-renderer" "embed-for-software-renderer-with-sdf")
## This requires CMake 3.23 and does not work in 3.26 AFAICT.
# define_property(TARGET PROPERTY SLINT_EMBED_RESOURCES
#     INITIALIZE_FROM_VARIABLE DEFAULT_SLINT_EMBED_RESOURCES)

# Reads the "main" file of a slint-project.json into `out_var`.
# string(JSON) rejects comments, so they're dropped first, skipping over string literals.
function(_slint_project_file_main project_file out_var)
    file(READ "${project_file}" content)
    string(LENGTH "${content}" length)
    set(json "")
    set(state "code")
    set(index 0)
    while(index LESS length)
        string(SUBSTRING "${content}" ${index} 2 pair)
        string(SUBSTRING "${pair}" 0 1 char)
        if(state STREQUAL "string")
            if(char STREQUAL "\\")
                string(APPEND json "${pair}")
                math(EXPR index "${index} + 1")
            else()
                string(APPEND json "${char}")
                if(char STREQUAL "\"")
                    set(state "code")
                endif()
            endif()
        elseif(state STREQUAL "line-comment")
            if(char STREQUAL "\n")
                string(APPEND json "${char}")
                set(state "code")
            endif()
        elseif(state STREQUAL "block-comment")
            if(pair STREQUAL "*/")
                math(EXPR index "${index} + 1")
                set(state "code")
            endif()
        elseif(pair STREQUAL "//")
            set(state "line-comment")
        elseif(pair STREQUAL "/*")
            math(EXPR index "${index} + 1")
            set(state "block-comment")
        else()
            string(APPEND json "${char}")
            if(char STREQUAL "\"")
                set(state "string")
            endif()
        endif()
        math(EXPR index "${index} + 1")
    endwhile()

    string(JSON main ERROR_VARIABLE error GET "${json}" main)
    if(error)
        message(FATAL_ERROR "${project_file} has no 'main' to compile: ${error}")
    endif()
    set(${out_var} "${main}" PARENT_SCOPE)
endfunction()

function(SLINT_TARGET_SOURCES target)
    # Parse the NAMESPACE argument
    cmake_parse_arguments(SLINT_TARGET_SOURCES "" "NAMESPACE;COMPILATION_UNITS;EDITION" "LIBRARY_PATHS" ${ARGN})

    get_target_property(enabled_features Slint::Slint SLINT_ENABLED_FEATURES)
    if ("SYSTEM_TESTING" IN_LIST enabled_features)
        list(APPEND SLINT_COMPILER_ENV_VARS SLINT_EMIT_DEBUG_INFO=1)
    endif()
    if (SLINT_BGRA_TEXTURES)
        list(APPEND SLINT_COMPILER_ENV_VARS SLINT_BGRA_TEXTURES=1)
    endif()
    if (DEFINED CMAKE_COLOR_DIAGNOSTICS)
        if (CMAKE_COLOR_DIAGNOSTICS)
            list(APPEND SLINT_COMPILER_ENV_VARS --unset=NO_COLOR CLICOLOR_FORCE=1)
        else()
            list(APPEND SLINT_COMPILER_ENV_VARS NO_COLOR=1)
        endif()
    elseif (CMAKE_GENERATOR MATCHES "Ninja")
        # Ninja gives commands a pipe as stderr, and strips colors itself when its output isn't a terminal.
        list(APPEND SLINT_COMPILER_ENV_VARS CLICOLOR_FORCE=1)
    endif()
    if (SLINT_COMPILER_ENV_VARS)
        set(SLINT_COMPILER_ENV ${CMAKE_COMMAND} -E env ${SLINT_COMPILER_ENV_VARS})
    endif()

    if (DEFINED SLINT_TARGET_SOURCES_NAMESPACE)
        # Remove the NAMESPACE argument from the list
        list(FIND ARGN "NAMESPACE" _index)
        list(REMOVE_AT ARGN ${_index})
        list(FIND ARGN "${SLINT_TARGET_SOURCES_NAMESPACE}" _index)
        list(REMOVE_AT ARGN ${_index})
        # If the namespace is not empty, add the --cpp-namespace argument
        set(_SLINT_CPP_NAMESPACE_ARG "--cpp-namespace=${SLINT_TARGET_SOURCES_NAMESPACE}")
    endif()

    if (DEFINED SLINT_TARGET_SOURCES_EDITION)
        set(_SLINT_EDITION_ARG "--edition=${SLINT_TARGET_SOURCES_EDITION}")
    endif()

    if (DEFINED SLINT_TARGET_SOURCES_COMPILATION_UNITS)
        if (NOT SLINT_TARGET_SOURCES_COMPILATION_UNITS MATCHES "^[0-9]+$")
            message(FATAL_ERROR "Expected number, got '${SLINT_TARGET_SOURCES_COMPILATION_UNITS}' for COMPILATION_UNITS argument")
        endif()
        set(compilation_units ${SLINT_TARGET_SOURCES_COMPILATION_UNITS})
    else()
        set(compilation_units 1)
    endif()

    while (SLINT_TARGET_SOURCES_LIBRARY_PATHS)
        list(POP_FRONT SLINT_TARGET_SOURCES_LIBRARY_PATHS name_and_path)
        list(APPEND _SLINT_CPP_LIBRARY_PATHS_ARG "-L")
        list(APPEND _SLINT_CPP_LIBRARY_PATHS_ARG "${name_and_path}")
    endwhile()

    foreach (it IN ITEMS ${SLINT_TARGET_SOURCES_UNPARSED_ARGUMENTS})
        get_filename_component(_SLINT_ABSOLUTE ${it} ABSOLUTE BASE_DIR ${CMAKE_CURRENT_SOURCE_DIR})
        get_filename_component(_SLINT_INPUT_NAME "${_SLINT_ABSOLUTE}" NAME)
        if(_SLINT_INPUT_NAME STREQUAL "slint-project.json")
            get_filename_component(_SLINT_ABSOLUTE "${_SLINT_ABSOLUTE}" DIRECTORY)
        endif()
        get_filename_component(_SLINT_ABSOLUTE "${_SLINT_ABSOLUTE}" REALPATH)
        set(_SLINT_INPUT_DEPENDENCY ${_SLINT_ABSOLUTE})
        if(IS_DIRECTORY "${_SLINT_ABSOLUTE}")
            set(_SLINT_INPUT_DEPENDENCY "${_SLINT_ABSOLUTE}/slint-project.json")
            _slint_project_file_main("${_SLINT_INPUT_DEPENDENCY}" _SLINT_MAIN)
            get_filename_component(_SLINT_BASE_NAME ${_SLINT_MAIN} NAME_WE)
            set_property(DIRECTORY APPEND PROPERTY CMAKE_CONFIGURE_DEPENDS "${_SLINT_INPUT_DEPENDENCY}")
        else()
            get_filename_component(_SLINT_BASE_NAME ${it} NAME_WE)
        endif()
        get_property(_SLINT_STYLE GLOBAL PROPERTY SLINT_STYLE)

        set(t_prop "$<TARGET_GENEX_EVAL:${target},$<TARGET_PROPERTY:${target},SLINT_EMBED_RESOURCES>>")
        set(global_fallback "${DEFAULT_SLINT_EMBED_RESOURCES}")
        set(embed "$<IF:$<STREQUAL:${t_prop},>,${global_fallback},${t_prop}>")

        set(scale_factor_target_prop "$<TARGET_GENEX_EVAL:${target},$<TARGET_PROPERTY:${target},SLINT_SCALE_FACTOR>>")
        set(scale_factor_arg "$<IF:$<STREQUAL:${scale_factor_target_prop},>,,--scale-factor=${scale_factor_target_prop}>")

        set(bundle_translations_prop "$<TARGET_GENEX_EVAL:${target},$<TARGET_PROPERTY:${target},SLINT_BUNDLE_TRANSLATIONS>>")
        set(bundle_translations_arg "$<IF:$<STREQUAL:${bundle_translations_prop},>,,--bundle-translations=${bundle_translations_prop}>")

        set(translation_domain_prop "$<TARGET_GENEX_EVAL:${target},$<TARGET_PROPERTY:${target},SLINT_TRANSLATION_DOMAIN>>")
        set(translation_domain_arg "$<IF:$<STREQUAL:${translation_domain_prop},>,${target},${translation_domain_prop}>")

        set(no_default_translation_context_bool "$<BOOL:$<TARGET_PROPERTY:${target},SLINT_NO_DEFAULT_TRANSLATION_CONTEXT>>")
        set(no_default_translation_context_arg "$<IF:${no_default_translation_context_bool},--no-default-translation-context,>")

        if (compilation_units GREATER 0)
            # We need to set this to empty, as this variable is reused in every foreach iteration.
            set(cpp_files "")
            foreach(cpp_num RANGE 1 ${compilation_units})
                list(APPEND cpp_files "${CMAKE_CURRENT_BINARY_DIR}/slint_generated_${_SLINT_BASE_NAME}_${cpp_num}.cpp")
            endforeach()
            list(TRANSFORM cpp_files PREPEND "--cpp-file=" OUTPUT_VARIABLE cpp_files_arg)
        endif()

        add_custom_command(
            OUTPUT ${CMAKE_CURRENT_BINARY_DIR}/${_SLINT_BASE_NAME}.h ${cpp_files}
            COMMAND ${SLINT_COMPILER_ENV} $<TARGET_FILE:Slint::slint-compiler> ${_SLINT_ABSOLUTE}
                -f cpp
                -o ${CMAKE_CURRENT_BINARY_DIR}/${_SLINT_BASE_NAME}.h
                --depfile ${CMAKE_CURRENT_BINARY_DIR}/${_SLINT_BASE_NAME}.d
                --style ${_SLINT_STYLE}
                ${_SLINT_EDITION_ARG}
                --embed-resources=${embed}
                --translation-domain=${translation_domain_arg}
                ${no_default_translation_context_arg}
                ${_SLINT_CPP_NAMESPACE_ARG}
                ${_SLINT_CPP_LIBRARY_PATHS_ARG}
                ${scale_factor_arg}
                ${bundle_translations_arg}
                ${cpp_files_arg}
            DEPENDS Slint::slint-compiler ${_SLINT_INPUT_DEPENDENCY}
            COMMENT "Generating ${_SLINT_BASE_NAME}.h"
            DEPFILE ${CMAKE_CURRENT_BINARY_DIR}/${_SLINT_BASE_NAME}.d
            WORKING_DIRECTORY ${CMAKE_BINARY_DIR}
        )

        target_sources(${target} PRIVATE ${CMAKE_CURRENT_BINARY_DIR}/${_SLINT_BASE_NAME}.h ${cpp_files})
    endforeach()
    target_include_directories(${target} PUBLIC "$<BUILD_INTERFACE:${CMAKE_CURRENT_BINARY_DIR}>")
endfunction()
