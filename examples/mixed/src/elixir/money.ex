# Used by receipt.ex: Elixir files may depend on each other in any order.
defmodule Money do
  def euros(cents), do: "€#{div(cents, 100)}.#{String.pad_leading(Integer.to_string(rem(cents, 100)), 2, "0")}"
end
