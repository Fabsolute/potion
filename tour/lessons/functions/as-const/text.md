# as const

A lambda can read the variables around it, but it cannot assign them. A `const` is read as it is.

A variable that changes needs `as const`: `count as const` is the value `count` has when the lambda is made, whatever happens to it later. So it is always clear which value a lambda sees.

Remove `as const` to see the message.
