# Regex.parse and split

An `r"..."` is checked when the program is built. When the pattern is only known later, because somebody typed it, `Regex.parse` makes one from text, and gives `#none` if it is not valid.

In the text that `Regex.replace` puts in, `$1` is the first group of the match and `$0` all of it.
