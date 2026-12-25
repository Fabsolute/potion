# Constraints

Inside a generic function nothing is known about `T`, so there is little to do with it. A constraint says more: `<T: number>` can be calculated with, and `<T: Money>` has the functions of the interface `Money`.

`T.zero()` calls the function of the struct that `T` stands for, so `total` works even on an empty list.
