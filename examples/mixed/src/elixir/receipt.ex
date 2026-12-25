defmodule Receipt do
  # Elixir → Potion through the bridge module Potion.Shop.
  alias Potion.Shop
  import Money, only: [euros: 1]

  def format(count, total) do
    "#{count} x #{euros(Shop.unit_price())} (#{euros(:tax.unit_price_with_tax())} with tax) = #{euros(total)}"
  end

  # A Potion struct: Potion.Item.new/1 builds one from keywords (`count`
  # has a default), update/2 changes fields, to_map/1 reads them all.
  def item(name, cents, count) do
    Potion.Item.new(name: name, cents: cents) |> Potion.Item.update(count: count)
  end

  def describe(item) do
    %{name: name, cents: cents, count: count} = Potion.Item.to_map(item)
    "#{count} x #{name} at #{euros(cents)} = #{euros(Potion.Item.total(item))}"
  end
end
