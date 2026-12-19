// Copyright © SixtyFPS GmbH <info@slint.dev>
// SPDX-License-Identifier: MIT

using Slint;

namespace Todo;

/// <summary>The logic of the todo list, which the desktop, Android, and iOS versions share.</summary>
internal static class TodoLogic
{
    public static ListModel<TodoItem> Connect(MainWindow window)
    {
        var todos = new ListModel<TodoItem>(
        [
            new() { Title = "Implement the .slint file", Checked = true },
            new() { Title = "Do the Rust part", Checked = true },
            new() { Title = "Make the C++ code" },
            new() { Title = "Write some JavaScript code" },
            new() { Title = "Write some C# code", Checked = true },
            new() { Title = "Test the application" },
            new() { Title = "Ship to customer" },
            new() { Title = "???" },
            new() { Title = "Profit" },
        ]);

        window.OnTodoAdded(title => todos.Add(new TodoItem { Title = title }));
        window.OnRemoveDone(() =>
        {
            for (var i = todos.Count - 1; i >= 0; i--)
            {
                if (todos[i].Checked)
                {
                    todos.RemoveAt(i);
                }
            }
        });

        var filtered = todos.Filter(todo => !window.HideDoneItems || !todo.Checked);
        var shown = filtered.Sort((a, b) => window.IsSortByName
                ? string.Compare(a.Title, b.Title, StringComparison.CurrentCultureIgnoreCase)
                : 0);
        window.OnApplySortingAndFiltering(() =>
        {
            filtered.Reset();
            window.TodoModel = window.HideDoneItems || window.IsSortByName ? shown : todos;
        });

        window.TodoModel = todos;
        return todos;
    }
}
