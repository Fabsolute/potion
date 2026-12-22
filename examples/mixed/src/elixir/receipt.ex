defmodule Receipt do
  # Elixir → Potion through the bridge module Potion.Shop.
  alias Potion.Shop
  import Money, only: [euros: 1]

  def format(count, total) do
    "#{count} x #{euros(Shop.unit_price())} (#{euros(:tax.unit_price_with_tax())} with tax) = #{euros(total)}"
  end
end
