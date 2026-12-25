# A server for each key

Often you want one process per user, room or order. `_` in a supervisor's entry leaves a field open, and that field becomes the key.

`App.Cart("ada")` is Ada's cart. It is started the first time somebody uses it.
