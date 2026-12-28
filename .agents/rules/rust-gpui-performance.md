## Rust + GPUI Performance Rules
- Never run blocking I/O or heavy init before `cx.open_window(...)`; offload to `cx.background_executor()`.
- Do not add `tokio` unless strictly required by a dependency; prefer GPUI's native executors.
- Avoid `.clone()` on large `String`/`Vec` inside `render()`; prefer `SharedString` and `Arc`.
- Keep `cx.notify()` scoped to the smallest `Entity`/`View` possible; avoid notifying root views.
- Always virtualize dynamic lists with `uniform_list` or `list`.

