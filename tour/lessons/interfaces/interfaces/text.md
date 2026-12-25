# Interfaces

An `interface` lists functions that a struct can promise to have. The struct names the interface after its fields and writes the functions.

A function that takes a `Drink` then takes every struct that implements it, and a `list<Drink>` can mix them. A function with a body in the interface is a default.
