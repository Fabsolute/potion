# cancel_timer and demonitor

`send_after` gives a reference to the timer, a `ref<#timer>`, and `cancel_timer` takes it back: `true` when it was in time, `false` when the message had already been sent.

`monitor` gives a `ref<#monitor>`, and `demonitor` stops watching. The type keeps the two apart: a timer cannot be given to `demonitor`.
