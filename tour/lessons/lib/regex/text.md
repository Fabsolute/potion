# Regular expressions

`r"..."` is a regular expression. Backslashes need no doubling in it, and flags follow the closing quote: `r"tea"i` ignores case.

`Regex.captures` gives the text of each group, the parts in parentheses, or `#none` when nothing matches.
