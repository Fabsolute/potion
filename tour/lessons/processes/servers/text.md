# Servers

Most long-lived processes keep a state and answer requests. `server` writes that for you, on top of OTP's `gen_server`: the fields are the state.

A `call` waits for its reply. It returns the reply, or `(reply, new state)`. A `cast` does not wait, and returns the new state.

A caller waits five seconds at most. For slow work, write a limit in milliseconds after the types: `export call report(c: Counter): string timeout 30_000`.

`start` gives a `server<Counter>`, and its calls look like ordinary ones.
