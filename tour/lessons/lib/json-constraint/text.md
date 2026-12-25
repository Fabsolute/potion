# Functions for anything with JSON

`T: json` accepts every type that has a JSON form: numbers, text, lists, maps, and structs made of these. With it you write your own functions around `Json.encode` and `Json.decode`.

The caller chooses the type. A type without a JSON form, such as a process, does not compile.
