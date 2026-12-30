# HTML

`html"..."` is a page or a part of one. It is a value of type `Html`, not a
`string`: text and HTML cannot be mixed up. Its tags are checked when the
program is built, and each `${...}` is escaped for the place it is in.

```potion
struct Order(id: int, item: string);

module Shop {
    export function layout(title: string, body: Html): Html -> html"""
        <!doctype html>
        <html lang="en">
          <head><meta charset="utf-8"><title>${title}</title></head>
          <body>${body}</body>
        </html>
        """;

    function row(order: Order): Html -> html"""<li><a href="/orders/${order.id}">${order.item}</a></li>""";

    export function orders(orders: list<Order>, error: Option<string>): Html {
        return layout("Orders", html"""
            ${orders == [] ? html"<p>No orders yet.</p>" : #none}
            <ul>${[o in orders -> row(o)]}</ul>
            ${match (error) {
                Ok(why) -> html"<p>${why}</p>",
                #none -> #none,
            }}
            """);
    }

    export function page(): string {
        return Html.to_string(orders([Order(1, "<tea>")], #none));
    }
}
```

`Html.to_string(html)` gives the text to send. It works in every program,
with or without a web package. [`potion_web`](https://github.com/potion-lang/web/blob/main/README.md#pages-and-forms)
sends pages (`Http.html(page)`) and reads forms.

## The literal

- Between single quotes (`html"<p>${text}</p>"`) a `"` is written `\"`.
  [`html"""..."""`](language.md#text-of-several-lines) may have `"` in it,
  and the closing line's indentation is taken off. Both may span lines, and
  so may a `${...}` in them.
- `\"` writes a `"` and `\$` a `$` (so `\${` writes `${`). Nothing else is an
  escape. Entities (`&nbsp;`, `&lt;`) are written as in any HTML.
- Spaces and line breaks stay as they are written.

## Values between tags

| The value | What it writes |
|---|---|
| `string`, a number, `bool`, an atom | its text, with `<`, `>`, `&`, `"` and `'` escaped |
| `Html` | its HTML |
| `list<Html>` | its parts, one after the other (a `#none` among them writes nothing) |
| a struct that is a [`Html.Renderable`](#structs-that-render-themselves), or a list of them | what its `render` gives |
| a struct with an [implicit cast](language.md#casts-of-structs) to `string` | that string, escaped |
| `#none` | nothing |

A union of these works too, so `c ? html"..." : #none` and a `match` with a
`#none` arm leave a part out. An `Option` is taken apart first (`${name ??
""}`). Another type is an error:

```potion
// error: write each element as `Html`
module Tags {
    export function all(tags: list<string>): Html {
        return html"<p>${tags}</p>";
    }
}
```

In a `<title>` or a `<textarea>` there is only text, so a `Html` cannot go
there.

## Structs that render themselves

```potion
struct Euro(cents: int): Html.Renderable {
    export function render(e: Euro): Html -> html"<b>${e.cents}</b> cents";
}

struct Offer(name: string, price: Euro): Html.Renderable {
    export function render(o: Offer): Html -> html"<li>${o.name}: ${o.price}</li>";
}

module Offers {
    export function list(offers: list<Offer>): Html -> html"<ul>${offers}</ul>";
    export function price(cents: int): Html -> html"<p>${cents == 0 ? "free" : Euro(cents)}</p>";
    export function row(parts: list<Html.Renderable>): Html -> html"<div>${parts}</div>";
}
```

- `Html.Renderable` is an [interface](language.md#interfaces) with one
  function, `render(value: T): Html`. Between tags, `${euro}` writes what
  `euro.render()` gives.
- So it is in a list and in a union: `${offers}` writes each offer, and
  `cents == 0 ? "free" : Euro(cents)` writes the text or the `Euro`.
- The `Html` keeps the struct as it is. `render` runs when the page is
  written (`Html.to_string`), so an error in it shows there, and two pages
  with equal structs are equal. (A server's `render` is called at once.)
- Different structs go in one list as a `list<Html.Renderable>`. A function
  for any of them takes a `<T: Html.Renderable>`.
- An attribute, a `<title>` and a `<textarea>` hold only text, so there a
  struct's fields are put in (`title="${euro.cents}"`).
- To send one alone, call it: `Html.to_string(euro.render())`.

## Values in attributes

- In quotes, a value is text: `class="row ${kind}"`, `title='${name}'`. It
  is escaped, and `#none` writes nothing.
- Without quotes, the value is the whole attribute: `disabled=${closed}`,
  `max=${limit}`. `true` writes the name alone (`disabled`), `false` and
  `#none` leave the attribute out, and anything else is written in quotes,
  which the compiler adds (`max="3"`).
- `aria-*`, `contenteditable`, `draggable` and `spellcheck` have a `false`
  that means something, so `aria-expanded=${open}` writes
  `aria-expanded="true"` or `aria-expanded="false"`. `#none` leaves them
  out.

## URLs

`href`, `src`, `action`, `formaction`, `cite`, `poster`, `background`,
`manifest`, `longdesc`, `xlink:href` and an `object`'s `data` hold URLs:

- A value at the start (`href=${url}`, `href="${url}"`, `href="${base}/x"`)
  is a URL. It may have the scheme `http`, `https`, `mailto` or `tel`, or
  none (`/orders`, `?page=2`, `#top`). Any other becomes `about:invalid`, so
  a `javascript:` URL from a user does not run.
- A value later in the URL is a part of it, and is percent-encoded:
  `href="/orders/${id}?q=${text}"`. A `/` in it becomes `%2F`. After
  `mailto:` and `tel:`, `@` and `+` stay.
- `${...}` cannot be used after another scheme (`data:${x}`), and no `:` may
  follow a value at the start (`${host}:8080`): put the whole start in the
  value.

## What is an error

The tags of each literal are checked on their own:

- a tag that is not closed, or closed in the wrong order. `<li>` and `<p>`
  need their end tags too; `<br>`, `<img>`, `<input>` and the others without
  one are written alone (`<br>` or `<br/>`);
- `<div/>`, which does not close the `div` in HTML (inside `<svg>` and
  `<math>`, `<path/>` is fine);
- an attribute given twice;
- a `<` that starts no tag: write `&lt;`;
- `${...}` as the name of a tag or an attribute, in a `<script>`, a
  `<style>`, a comment, `style`, `srcdoc` or an `on...` attribute. There is
  no escaping that is right for all of these. Give data to a script in an
  attribute, `data-id="${id}"`, and read it there with `element.dataset.id`.

```potion
// error: `</b>` comes before the `</i>` of the `<i>` inside it
module Crossed {
    export function f(): Html -> html"<p><b><i>tea</b></i></p>";
}
```

```potion
// error: `${...}` cannot be used in a `<script>`
module Script {
    export function f(id: int): Html -> html"<script>load(${id})</script>";
}
```

The names of tags and attributes are not checked: `<my-list>` and
`hx-get="..."` are fine.

## HTML from elsewhere

`Markdown.to_html(text)` makes a `Html` of [Markdown](language.md#markdown), a
user's too.

`Html.raw(text)` makes a `Html` of text that is HTML already, such as what
another program gives. Nothing in it is escaped or checked, so never give
it text that a user wrote.

## Details

- `html"..."` is not usable in pure functions, in patterns or as a module's
  constant, and a `Html` has no JSON form.
- A value keeps its fixed text and its `${...}` values apart until
  `to_string`. For Erlang and Elixir it is an opaque term: give them
  `Html.to_string(page)`.
