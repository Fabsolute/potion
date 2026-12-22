defmodule Stats do
  alias Potion.System.Math

  def sum_of_squares(xs), do: xs |> Enum.map(&Math.square/1) |> Enum.sum()
end
