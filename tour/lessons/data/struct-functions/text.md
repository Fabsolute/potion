# Struct functions as values

`ada.with_title("Dr.")` calls a function of the struct. Without the parentheses, `ada.with_title` is a function that has `ada` filled in and waits for the rest.

`User.with_title` is the plain function, with the user as its first parameter. A function that takes no user, such as `User.guest()`, is always called by the struct's name.
