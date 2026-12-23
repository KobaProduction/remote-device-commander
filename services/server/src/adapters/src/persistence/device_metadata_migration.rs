//! Account-scoped aliases and last reported installed client metadata.
use sea_orm_migration::prelude::*;

pub(super) struct M0010;

impl MigrationName for M0010 {
    fn name(&self) -> &'static str {
        "m0010_device_metadata"
    }
}

#[async_trait::async_trait]
impl MigrationTrait for M0010 {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .add_column(ColumnDef::new(Alias::new("alias")).string_len(128))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .add_column(ColumnDef::new(Alias::new("alias_key")).string_len(128))
                    .to_owned(),
            )
            .await?;
        manager
            .create_index(
                Index::create()
                    .name("uq_active_account_device_alias")
                    .table(Alias::new("access_grant"))
                    .col(Alias::new("issuer"))
                    .col(Alias::new("subject"))
                    .col(Alias::new("alias_key"))
                    .unique()
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .add_column(ColumnDef::new(Alias::new("client_version")).string_len(64))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .add_column(ColumnDef::new(Alias::new("release_channel")).string_len(16))
                    .to_owned(),
            )
            .await
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .drop_column(Alias::new("release_channel"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("device_registration"))
                    .drop_column(Alias::new("client_version"))
                    .to_owned(),
            )
            .await?;
        manager
            .drop_index(
                Index::drop()
                    .name("uq_active_account_device_alias")
                    .table(Alias::new("access_grant"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .drop_column(Alias::new("alias_key"))
                    .to_owned(),
            )
            .await?;
        manager
            .alter_table(
                Table::alter()
                    .table(Alias::new("access_grant"))
                    .drop_column(Alias::new("alias"))
                    .to_owned(),
            )
            .await
    }
}
