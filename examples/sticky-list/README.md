# Sticky List

A list with section headers that stick to the top while their rows scroll by.
The next section's header pushes the current one out.

![Scrolling the sticky list](sticky-list.gif "Sticky List")

The `ListView`'s `item-at-anchor` gives the index of the topmost visible row.
`item-anchor-offset` measures that row's top relative to the viewport's top edge.
Add that row's height and the heights of the intervening rows to the offset to locate the next header.

Run it:

```sh
cargo run -p slint-viewer -- examples/sticky-list/slint-project.json
```

[Online code editor](https://slint.dev/snapshots/master/editor/index.html?load_url=https://raw.githubusercontent.com/slint-ui/slint/master/examples/sticky-list/sticky-list.slint)
