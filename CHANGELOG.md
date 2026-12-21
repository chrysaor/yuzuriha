# Changelog

## Unreleased

- Add fixed pool and lane limits with immediate rejection.
- Share idle capacity between tenants using bounded queues, base priorities,
  weighted surplus allocation and independent upstream limits.
- Cover waiting and execution with one deadline and release reservations on drop.
