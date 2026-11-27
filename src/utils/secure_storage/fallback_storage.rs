//! Maps to: CC `utils/secureStorage/fallbackStorage.ts`.

use super::{SecureStorageBackend, SecureStorageData, SecureStorageUpdate};

pub(crate) struct FallbackStorage {
    name: String,
    primary: Box<dyn SecureStorageBackend>,
    secondary: Box<dyn SecureStorageBackend>,
}

impl SecureStorageBackend for FallbackStorage {
    /// Maps to: CC `utils/secureStorage/fallbackStorage.ts:12` returned `name`.
    fn name(&self) -> &str {
        &self.name
    }

    /// Maps to: CC `utils/secureStorage/fallbackStorage.ts:13-19` returned `read`.
    fn read(&self) -> Option<SecureStorageData> {
        self.primary
            .read()
            .or_else(|| self.secondary.read())
            .or_else(|| Some(serde_json::json!({})))
    }

    /// Maps to: CC `utils/secureStorage/fallbackStorage.ts:20-26` returned
    /// `readAsync`: the primary's value, else the secondary's, else `{}`.
    /// The primary's read starts during the call, as CC's does.
    fn read_async(&self) -> futures::future::BoxFuture<'_, Option<SecureStorageData>> {
        let primary = self.primary.read_async();
        Box::pin(async move {
            if let Some(result) = primary.await {
                return Some(result);
            }
            Some(
                self.secondary
                    .read_async()
                    .await
                    .unwrap_or_else(|| serde_json::json!({})),
            )
        })
    }

    /// Maps to: CC `utils/secureStorage/fallbackStorage.ts:27-61` returned `update`.
    /// L2 (`OAuth credential side-effect closure`): a typed closed-outlet error
    /// is propagated and never converted into a secondary credential write.
    fn update(&self, data: &SecureStorageData) -> anyhow::Result<SecureStorageUpdate> {
        let primary_data_before = self.primary.read();
        let primary_result = self.primary.update(data)?;
        if primary_result.success {
            if primary_data_before.is_none() {
                let _ = self.secondary.delete()?;
            }
            return Ok(primary_result);
        }

        let fallback_result = self.secondary.update(data)?;
        if fallback_result.success {
            if primary_data_before.is_some() {
                let _ = self.primary.delete()?;
            }
            return Ok(SecureStorageUpdate {
                success: true,
                warning: fallback_result.warning,
            });
        }

        Ok(SecureStorageUpdate {
            success: false,
            warning: None,
        })
    }

    /// Maps to: CC `utils/secureStorage/fallbackStorage.ts:63-68` returned `delete`.
    fn delete(&self) -> anyhow::Result<bool> {
        let primary_success = self.primary.delete()?;
        let secondary_success = self.secondary.delete()?;
        Ok(primary_success || secondary_success)
    }
}

/// Maps to: CC `utils/secureStorage/fallbackStorage.ts:7-62`
/// `createFallbackStorage`.
pub(crate) fn create_fallback_storage(
    primary: Box<dyn SecureStorageBackend>,
    secondary: Box<dyn SecureStorageBackend>,
) -> FallbackStorage {
    let name = format!("{}-with-{}-fallback", primary.name(), secondary.name());
    FallbackStorage {
        name,
        primary,
        secondary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A store whose reads give a fixed value; it is never written.
    struct Fixed(Option<SecureStorageData>);

    impl SecureStorageBackend for Fixed {
        fn name(&self) -> &str {
            "fixed"
        }

        fn read(&self) -> Option<SecureStorageData> {
            self.0.clone()
        }

        fn read_async(&self) -> futures::future::BoxFuture<'_, Option<SecureStorageData>> {
            Box::pin(std::future::ready(self.0.clone()))
        }

        fn update(&self, _data: &SecureStorageData) -> anyhow::Result<SecureStorageUpdate> {
            unreachable!("not written")
        }

        fn delete(&self) -> anyhow::Result<bool> {
            unreachable!("not deleted")
        }
    }

    fn read_async(
        primary: Option<SecureStorageData>,
        secondary: Option<SecureStorageData>,
    ) -> Option<SecureStorageData> {
        let storage = create_fallback_storage(Box::new(Fixed(primary)), Box::new(Fixed(secondary)));
        futures::executor::block_on(storage.read_async())
    }

    /// CC `readAsync` (`fallbackStorage.ts:20-26`): the primary's value, else
    /// the secondary's, else `{}`.
    #[test]
    fn read_async_falls_back_to_the_secondary_then_an_empty_object() {
        let primary = serde_json::json!({"from": "primary"});
        let secondary = serde_json::json!({"from": "secondary"});
        assert_eq!(
            read_async(Some(primary.clone()), Some(secondary.clone())),
            Some(primary)
        );
        assert_eq!(read_async(None, Some(secondary.clone())), Some(secondary));
        assert_eq!(read_async(None, None), Some(serde_json::json!({})));
    }
}
