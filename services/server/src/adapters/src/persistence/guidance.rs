use super::SeaRegistry;
use crate::guidance::Preferences;
use base64::{Engine, engine::general_purpose::STANDARD};
use rdc_server_application::UseCaseError;
use rdc_server_domain::PrincipalRef;
use sea_orm::{ConnectionTrait, Statement};

fn binding(actor: &PrincipalRef, revision: i32) -> String {
    format!(
        "{}:{}:{}:{revision}",
        actor.issuer().len(),
        actor.issuer(),
        actor.subject()
    )
}

fn unavailable<T>(_: T) -> UseCaseError {
    UseCaseError::Unavailable
}

impl SeaRegistry {
    pub(crate) async fn preferences(
        &self,
        actor: &PrincipalRef,
    ) -> Result<Preferences, UseCaseError> {
        let query = Statement::from_sql_and_values(
            self.db.get_database_backend(),
            "SELECT revision, payload FROM account_guidance WHERE issuer = $1 AND subject = $2",
            [actor.issuer().into(), actor.subject().into()],
        );
        let Some(row) = self.db.query_one_raw(query).await.map_err(unavailable)? else {
            return Ok(Preferences::default());
        };
        let revision = row.try_get("", "revision").map_err(unavailable)?;
        let payload: String = row.try_get("", "payload").map_err(unavailable)?;
        let bytes = STANDARD.decode(payload).map_err(unavailable)?;
        let data = self
            .cipher
            .open(&binding(actor, revision), "account-guidance", &bytes)?;
        let entries = serde_json::from_str(&data).map_err(unavailable)?;
        Ok(Preferences { revision, entries })
    }

    pub(crate) async fn save_preferences(
        &self,
        actor: &PrincipalRef,
        user: &Preferences,
    ) -> Result<bool, UseCaseError> {
        let next = user
            .revision
            .checked_add(1)
            .ok_or(UseCaseError::InvalidInput)?;
        let data = serde_json::to_string(&user.entries).map_err(unavailable)?;
        let encrypted = self
            .cipher
            .seal(&binding(actor, next), "account-guidance", &data)?;
        let sql = if user.revision == 0 {
            "INSERT INTO account_guidance (revision,payload,issuer,subject) VALUES ($1,$2,$3,$4) ON CONFLICT (issuer,subject) DO NOTHING"
        } else {
            "UPDATE account_guidance SET revision=$1, payload=$2 WHERE issuer=$3 AND subject=$4 AND revision=$1-1"
        };
        let command = Statement::from_sql_and_values(
            self.db.get_database_backend(),
            sql,
            [
                next.into(),
                STANDARD.encode(encrypted).into(),
                actor.issuer().into(),
                actor.subject().into(),
            ],
        );
        Ok(self
            .db
            .execute_raw(command)
            .await
            .map_err(unavailable)?
            .rows_affected()
            == 1)
    }
}
