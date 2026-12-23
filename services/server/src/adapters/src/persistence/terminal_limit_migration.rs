//! Durable device-scoped terminal capacity; existing registrations retain four slots.
use sea_orm_migration::prelude::*;

pub(super) struct M0009;

impl MigrationName for M0009 {
    fn name(&self) -> &'static str {
        "m0009_device_terminal_limit"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for M0009 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .add_column(
                        ColumnDef::new(Alias::new("terminal_limit"))
                            .integer()
                            .not_null()
                            .default(4),
                    )
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .drop_column(Alias::new("terminal_limit"))
                    .to_owned(),
            )
            .await
    }
}
