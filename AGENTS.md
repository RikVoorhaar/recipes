# Documentation

Keep the main README readable and skimmable for ordinary users. Put detailed
protocol, implementation, and operator documentation in `docs/`, and link to
it from the README where helpful.

# Database schema changes

Before changing the database schema, follow the
[schema and migration workflow](docs/database-schema.md). Keep the checked-in
Diesel schema in sync with the SQLite migrations. Add a new numbered SQLx
migration instead of editing an applied one. Run `make schema-check` and test
both a fresh database and an upgrade from a populated database.

# GitHub pull request comments

Start every agent-authored PR comment, review comment, and reply with
`[OpenCode bot — <model name>]`, using the name of the model writing the comment.
This also applies to standalone review summaries.
