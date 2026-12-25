# Servers

Most long-lived processes keep a state and answer requests. `server` writes that for you, on top of OTP's `gen_server`: the fields are the state.

A `call` waits for its reply. It returns the reply, or `(reply, new state)`. A `cast` does not wait, and returns the new state.

`start` gives a `server<Counter>`, and its calls look like ordinary ones.
