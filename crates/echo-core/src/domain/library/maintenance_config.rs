//! Maintenance configuration for automatic data lifecycle management.

use serde::{Deserialize, Serialize};

use crate::error::{Error, ValidationSubject};

/// User configuration for automatic library maintenance.
///
/// A missing configuration or any missing field uses the implementation defaults.
/// Validation runs before maintenance performs any cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MaintenanceConfig {
    /// Enable automatic maintenance during maintenance cycles (default: true)
    pub auto_maintenance_enabled: bool,

    /// Legacy checkpoint retention count kept for configuration compatibility
    /// (default: 10, minimum: 3). Sharded checkpoint cleanup removes unreferenced
    /// chunks by age; this field does not control deletion.
    pub checkpoint_retention_count: u32,

    /// Legacy compatibility field kept for existing manifests (default: 24,
    /// minimum: 1). Orphan chunk collection follows the two-root reference
    /// graph and content digests only; this field no longer controls deletion.
    pub checkpoint_orphan_min_age_hours: u32,

    /// Days to retain tombstones before cleanup (default: 30, minimum: 7)
    pub tombstone_retention_days: u32,

    /// Days before flagging pending mutations as potentially stuck (default: 30, minimum: 7)
    pub pending_timeout_days: u32,

    /// Enable automatic deletion of timeout pending mutations (default: false)
    pub auto_cleanup_timeout_pending: bool,

    /// Days after which expired pending mutations are automatically deleted when
    /// `auto_cleanup_timeout_pending` is enabled (default: 90, minimum: 60 when enabled).
    pub pending_auto_cleanup_days: u32,

    /// Enable the read-only records quality audit (default: true). Records
    /// are never deleted or rewritten for quality diagnostics.
    pub optimize_records_quality: bool,
}

impl Default for MaintenanceConfig {
    fn default() -> Self {
        Self {
            auto_maintenance_enabled: true,
            checkpoint_retention_count: 10,
            checkpoint_orphan_min_age_hours: 24,
            tombstone_retention_days: 30,
            pending_timeout_days: 30,
            auto_cleanup_timeout_pending: false,
            pending_auto_cleanup_days: 90,
            optimize_records_quality: true,
        }
    }
}

impl MaintenanceConfig {
    /// Validate configuration parameters.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Validation`] if any parameter is out of acceptable range.
    pub fn validate(&self) -> Result<(), Error> {
        if self.checkpoint_retention_count < 3 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "checkpoint_retention_count",
                "must be at least 3",
            ));
        }

        if self.checkpoint_orphan_min_age_hours < 1 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "checkpoint_orphan_min_age_hours",
                "must be at least 1",
            ));
        }

        if self.tombstone_retention_days < 7 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "tombstone_retention_days",
                "must be at least 7",
            ));
        }

        if self.pending_timeout_days < 7 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "pending_timeout_days",
                "must be at least 7",
            ));
        }

        if self.auto_cleanup_timeout_pending && self.pending_auto_cleanup_days < 60 {
            return Err(Error::validation(
                ValidationSubject::Other,
                "pending_auto_cleanup_days",
                "must be at least 60 when auto_cleanup_timeout_pending is enabled",
            ));
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_valid() {
        let config = MaintenanceConfig::default();
        assert!(config.validate().is_ok());
    }

    #[test]
    fn validates_checkpoint_retention_count() {
        let mut config = MaintenanceConfig {
            checkpoint_retention_count: 2,
            ..MaintenanceConfig::default()
        };
        assert!(config.validate().is_err());

        config.checkpoint_retention_count = 3;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn validates_tombstone_retention_days() {
        let mut config = MaintenanceConfig {
            tombstone_retention_days: 6,
            ..MaintenanceConfig::default()
        };
        assert!(config.validate().is_err());

        config.tombstone_retention_days = 7;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn validates_pending_timeout_days() {
        let mut config = MaintenanceConfig {
            pending_timeout_days: 6,
            ..MaintenanceConfig::default()
        };
        assert!(config.validate().is_err());

        config.pending_timeout_days = 7;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn pending_cleanup_defaults_are_safe() {
        let config = MaintenanceConfig::default();
        assert!(!config.auto_cleanup_timeout_pending);
        assert_eq!(config.pending_auto_cleanup_days, 90);
    }

    #[test]
    fn validates_pending_auto_cleanup_days_when_enabled() {
        let mut config = MaintenanceConfig {
            auto_cleanup_timeout_pending: true,
            pending_auto_cleanup_days: 59,
            ..MaintenanceConfig::default()
        };
        assert!(config.validate().is_err());

        config.pending_auto_cleanup_days = 60;
        assert!(config.validate().is_ok());

        config.auto_cleanup_timeout_pending = false;
        config.pending_auto_cleanup_days = 0;
        assert!(config.validate().is_ok());
    }

    #[test]
    fn missing_pending_cleanup_fields_use_defaults() {
        let config: MaintenanceConfig = serde_json::from_str("{}").unwrap();
        assert!(!config.auto_cleanup_timeout_pending);
        assert_eq!(config.pending_auto_cleanup_days, 90);
        assert_eq!(config.checkpoint_orphan_min_age_hours, 24);
    }

    #[test]
    fn serialization_roundtrip() {
        let config = MaintenanceConfig::default();
        let json = serde_json::to_string(&config).unwrap();
        let deserialized: MaintenanceConfig = serde_json::from_str(&json).unwrap();

        assert_eq!(
            config.auto_maintenance_enabled,
            deserialized.auto_maintenance_enabled
        );
        assert_eq!(
            config.checkpoint_retention_count,
            deserialized.checkpoint_retention_count
        );
        assert_eq!(
            config.auto_cleanup_timeout_pending,
            deserialized.auto_cleanup_timeout_pending
        );
        assert_eq!(
            config.pending_auto_cleanup_days,
            deserialized.pending_auto_cleanup_days
        );
    }
}
