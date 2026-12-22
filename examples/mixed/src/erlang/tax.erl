-module(tax).
-include("tax.hrl").
-export([with_tax/1, unit_price_with_tax/0]).

with_tax(Cents) -> Cents + Cents * ?TAX_PERCENT div 100.

%% Erlang → Potion: Potion modules are 'Potion.<Name>'.
unit_price_with_tax() -> with_tax('Potion.Shop':unit_price()).
