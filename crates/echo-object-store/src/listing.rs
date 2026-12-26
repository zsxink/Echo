//! Strict S3 listings for explicit maintenance. Every pagination response is
//! checked for scope, counts, ordering, end markers and duplicate cursors
//! before any object can become a cleanup candidate.
use crate::{bounded, S3Client};
use echo_core::application::ports::object_store::maintenance::{
    MultipartUpload, ObjectVersion, RemoteObject, VersionListing,
};
use echo_core::application::ports::object_store::{StoreError, StoreResult};
use echo_core::domain::object_store::maintenance::VersioningState;
use reqwest::Method;
use serde::Deserialize;
use std::collections::BTreeSet;

const MAX_PAGES: usize = 4096;
const MAX_ENTRIES: usize = 1_000_000;
const LIST_LIMIT: usize = 16 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListObjectsV2 {
    prefix: String,
    is_truncated: bool,
    key_count: usize,
    #[serde(default)]
    contents: Vec<ListedObject>,
    next_continuation_token: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedObject {
    key: String,
    last_modified: String,
    #[serde(rename = "ETag")]
    etag: String,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListUploads {
    prefix: String,
    is_truncated: bool,
    next_key_marker: Option<String>,
    next_upload_id_marker: Option<String>,
    #[serde(default, rename = "Upload")]
    uploads: Vec<ListedUpload>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedUpload {
    key: String,
    upload_id: String,
    initiated: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct VersioningConfiguration {
    status: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListVersions {
    prefix: String,
    is_truncated: bool,
    next_key_marker: Option<String>,
    next_version_id_marker: Option<String>,
    #[serde(default)]
    version: Vec<ListedVersion>,
    #[serde(default)]
    delete_marker: Vec<ListedDeleteMarker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedVersion {
    key: String,
    version_id: String,
    is_latest: bool,
    last_modified: Option<String>,
    #[serde(rename = "ETag")]
    etag: Option<String>,
    size: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ListedDeleteMarker {
    key: String,
    version_id: String,
    is_latest: bool,
    last_modified: Option<String>,
}

pub fn list_objects(client: &S3Client, prefix: &str) -> StoreResult<Vec<RemoteObject>> {
    let full = full_prefix(client, prefix)?;
    let mut cursor: Option<String> = None;
    let mut seen_tokens = BTreeSet::new();
    let mut seen_keys = BTreeSet::new();
    let mut last_key: Option<String> = None;
    let mut objects = Vec::new();
    for page_index in 0..MAX_PAGES {
        let mut query = vec![
            ("list-type", "2"),
            ("prefix", full.as_str()),
            ("max-keys", "1000"),
        ];
        if let Some(token) = &cursor {
            query.push(("continuation-token", token.as_str()));
        }
        let bytes = get_xml(client, &query)?;
        let page: ListObjectsV2 =
            quick_xml::de::from_reader(bytes.as_slice()).map_err(|_| StoreError::Invalid)?;
        if page.prefix != full
            || page.key_count != page.contents.len()
            || page.contents.len() > 1000
        {
            return Err(StoreError::Invalid);
        }
        for entry in &page.contents {
            let relative = scoped_key(&entry.key, &full)?;
            let token = entry.etag.clone();
            if !crate::valid_token(&token) {
                return Err(StoreError::Invalid);
            }
            let modified = parse_iso8601_utc(&entry.last_modified).ok_or(StoreError::Invalid)?;
            if last_key
                .as_ref()
                .is_some_and(|previous| previous >= &relative)
                || !seen_keys.insert(relative.clone())
            {
                return Err(StoreError::Invalid);
            }
            last_key = Some(relative.clone());
            objects.push(RemoteObject {
                key: relative,
                byte_len: entry.size,
                token,
                modified_epoch_secs: Some(modified),
            });
            if objects.len() > MAX_ENTRIES {
                return Err(StoreError::Invalid);
            }
        }
        match paginate(
            page.is_truncated,
            page.next_continuation_token,
            &mut seen_tokens,
            page_index,
            page.contents.is_empty(),
        )? {
            Some(next) => cursor = Some(next),
            None => return Ok(objects),
        }
    }
    Err(StoreError::Invalid)
}

pub fn list_uploads(client: &S3Client, prefix: &str) -> StoreResult<Vec<MultipartUpload>> {
    let full = full_prefix(client, prefix)?;
    let mut cursor: Option<(String, String)> = None;
    let mut seen_markers = BTreeSet::new();
    let mut seen_uploads = BTreeSet::new();
    let mut uploads = Vec::new();
    for page_index in 0..MAX_PAGES {
        let mut query = vec![
            ("uploads", ""),
            ("prefix", full.as_str()),
            ("max-uploads", "1000"),
        ];
        if let Some((key_marker, upload_id_marker)) = &cursor {
            query.push(("key-marker", key_marker.as_str()));
            query.push(("upload-id-marker", upload_id_marker.as_str()));
        }
        let bytes = get_xml(client, &query)?;
        let page: ListUploads =
            quick_xml::de::from_reader(bytes.as_slice()).map_err(|_| StoreError::Invalid)?;
        if page.prefix != full || page.uploads.len() > 1000 {
            return Err(StoreError::Invalid);
        }
        for entry in &page.uploads {
            let relative = scoped_key(&entry.key, &full)?;
            if entry.upload_id.is_empty() || entry.upload_id.len() > 2048 {
                return Err(StoreError::Invalid);
            }
            if !seen_uploads.insert((relative.clone(), entry.upload_id.clone())) {
                return Err(StoreError::Invalid);
            }
            let initiated_epoch_secs = optional_timestamp(entry.initiated.as_deref())?;
            uploads.push(MultipartUpload {
                key: relative,
                upload_id: entry.upload_id.clone(),
                initiated_epoch_secs,
            });
            if uploads.len() > MAX_ENTRIES {
                return Err(StoreError::Invalid);
            }
        }
        match upload_paginate(&page, &mut seen_markers, page_index)? {
            Some(next) => cursor = Some(next),
            None => return Ok(uploads),
        }
    }
    Err(StoreError::Invalid)
}

pub fn list_versions(client: &S3Client, prefix: &str) -> StoreResult<VersionListing> {
    let state = bucket_versioning(client)?;
    let full = full_prefix(client, prefix)?;
    let mut cursor: Option<(String, String)> = None;
    let mut seen_markers = BTreeSet::new();
    let mut seen_versions = BTreeSet::new();
    let mut last_version_key: Option<String> = None;
    let mut last_marker_key: Option<String> = None;
    let mut versions = Vec::new();
    for page_index in 0..MAX_PAGES {
        let mut query = vec![
            ("versions", ""),
            ("prefix", full.as_str()),
            ("max-keys", "1000"),
        ];
        if let Some((key_marker, version_marker)) = &cursor {
            query.push(("key-marker", key_marker.as_str()));
            query.push(("version-id-marker", version_marker.as_str()));
        }
        let bytes = get_xml(client, &query)?;
        let page: ListVersions =
            quick_xml::de::from_reader(bytes.as_slice()).map_err(|_| StoreError::Invalid)?;
        let count = page.version.len() + page.delete_marker.len();
        if page.prefix != full || count > 1000 {
            return Err(StoreError::Invalid);
        }
        for entry in &page.version {
            let relative = scoped_key(&entry.key, &full)?;
            if entry.version_id.is_empty()
                || !seen_versions.insert((relative.clone(), entry.version_id.clone()))
            {
                return Err(StoreError::Invalid);
            }
            if last_version_key
                .as_ref()
                .is_some_and(|previous| previous > &relative)
            {
                return Err(StoreError::Invalid);
            }
            last_version_key = Some(relative.clone());
            if entry
                .etag
                .as_deref()
                .is_some_and(|tag| !crate::valid_token(tag))
            {
                return Err(StoreError::Invalid);
            }
            let modified = optional_timestamp(entry.last_modified.as_deref())?;
            versions.push(ObjectVersion {
                key: relative,
                version_id: entry.version_id.clone(),
                is_latest: entry.is_latest,
                delete_marker: false,
                byte_len: entry.size,
                modified_epoch_secs: modified,
            });
        }
        for entry in &page.delete_marker {
            let relative = scoped_key(&entry.key, &full)?;
            if entry.version_id.is_empty()
                || !seen_versions.insert((relative.clone(), entry.version_id.clone()))
            {
                return Err(StoreError::Invalid);
            }
            if last_marker_key
                .as_ref()
                .is_some_and(|previous| previous > &relative)
            {
                return Err(StoreError::Invalid);
            }
            last_marker_key = Some(relative.clone());
            let modified = optional_timestamp(entry.last_modified.as_deref())?;
            versions.push(ObjectVersion {
                key: relative,
                version_id: entry.version_id.clone(),
                is_latest: entry.is_latest,
                delete_marker: true,
                byte_len: 0,
                modified_epoch_secs: modified,
            });
        }
        match version_paginate(&page, &mut seen_markers, page_index, count)? {
            Some(next) => cursor = Some(next),
            None => return Ok(VersionListing { state, versions }),
        }
    }
    Err(StoreError::Invalid)
}

fn bucket_versioning(client: &S3Client) -> StoreResult<VersioningState> {
    let bytes = get_xml(client, &[("versioning", "")])?;
    let config: VersioningConfiguration =
        quick_xml::de::from_reader(bytes.as_slice()).map_err(|_| StoreError::Invalid)?;
    match config.status.as_deref() {
        None | Some("") => Ok(VersioningState::Disabled),
        Some("Enabled") => Ok(VersioningState::Enabled),
        Some("Suspended") => Ok(VersioningState::Suspended),
        Some(_) => Err(StoreError::Invalid),
    }
}

fn paginate(
    truncated: bool,
    next: Option<String>,
    seen: &mut BTreeSet<String>,
    page_index: usize,
    empty: bool,
) -> StoreResult<Option<String>> {
    if truncated {
        let token = next
            .filter(|value| !value.is_empty())
            .ok_or(StoreError::Invalid)?;
        if empty || !seen.insert(token.clone()) || page_index + 1 >= MAX_PAGES {
            return Err(StoreError::Invalid);
        }
        Ok(Some(token))
    } else if next.is_some() {
        Err(StoreError::Invalid)
    } else {
        Ok(None)
    }
}

fn upload_paginate(
    page: &ListUploads,
    seen: &mut BTreeSet<(String, String)>,
    page_index: usize,
) -> StoreResult<Option<(String, String)>> {
    if page.is_truncated {
        let key = page
            .next_key_marker
            .clone()
            .filter(|value| !value.is_empty())
            .ok_or(StoreError::Invalid)?;
        let upload = page
            .next_upload_id_marker
            .clone()
            .ok_or(StoreError::Invalid)?;
        let marker = (key, upload);
        if page.uploads.is_empty() || !seen.insert(marker.clone()) || page_index + 1 >= MAX_PAGES {
            return Err(StoreError::Invalid);
        }
        Ok(Some(marker))
    } else if page.next_key_marker.is_some() || page.next_upload_id_marker.is_some() {
        Err(StoreError::Invalid)
    } else {
        Ok(None)
    }
}

fn version_paginate(
    page: &ListVersions,
    seen: &mut BTreeSet<(String, String)>,
    page_index: usize,
    count: usize,
) -> StoreResult<Option<(String, String)>> {
    if page.is_truncated {
        let key = page
            .next_key_marker
            .clone()
            .filter(|value| !value.is_empty())
            .ok_or(StoreError::Invalid)?;
        let version = page
            .next_version_id_marker
            .clone()
            .ok_or(StoreError::Invalid)?;
        let marker = (key, version);
        if count == 0 || !seen.insert(marker.clone()) || page_index + 1 >= MAX_PAGES {
            return Err(StoreError::Invalid);
        }
        Ok(Some(marker))
    } else if page.next_key_marker.is_some() || page.next_version_id_marker.is_some() {
        Err(StoreError::Invalid)
    } else {
        Ok(None)
    }
}

fn get_xml(client: &S3Client, query: &[(&str, &str)]) -> StoreResult<Vec<u8>> {
    let response = client.request(Method::GET, "", query, &[], vec![])?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(StoreError::Invalid);
    }
    bounded(response, LIST_LIMIT)
}

fn full_prefix(client: &S3Client, prefix: &str) -> StoreResult<String> {
    if prefix.len() > 1024 || prefix.starts_with('/') || prefix.contains("//") {
        return Err(StoreError::Invalid);
    }
    if prefix.split('/').any(|part| {
        part.trim() != part
            || part.contains(['\\', '%', '?', '#', ':'])
            || part.chars().any(char::is_control)
            || matches!(part, "." | "..")
    }) {
        return Err(StoreError::Invalid);
    }
    let full = format!("{}{}", client.endpoint.prefix, prefix);
    if full.len() > 1024 {
        return Err(StoreError::Invalid);
    }
    Ok(full)
}

fn scoped_key(full_key: &str, prefix: &str) -> StoreResult<String> {
    let relative = full_key.strip_prefix(prefix).ok_or(StoreError::Invalid)?;
    if relative.is_empty() || relative.len() > 1024 || relative.starts_with('/') {
        return Err(StoreError::Invalid);
    }
    Ok(relative.to_owned())
}

pub fn parse_http_date(value: &str) -> Option<u64> {
    let mut parts = value.split_whitespace();
    let _weekday = parts.next()?;
    let day = parts.next()?.parse::<u32>().ok()?;
    let month = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year = parts.next()?.parse::<u32>().ok()?;
    let time = parts.next()?;
    let mut clock = time.split(':');
    let hour = clock.next()?.parse::<u32>().ok()?;
    let minute = clock.next()?.parse::<u32>().ok()?;
    let second = clock.next()?.parse::<u32>().ok()?;
    if clock.next().is_some() || parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    if !(1..=31).contains(&day)
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(i64::from(year), month, day);
    if days < 0 {
        return None;
    }
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second))?;
    u64::try_from(seconds).ok()
}

pub fn parse_iso8601_utc(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = digits(&bytes[0..4])?;
    let month = digits(&bytes[5..7])?;
    let day = digits(&bytes[8..10])?;
    let hour = digits(&bytes[11..13])?;
    let minute = digits(&bytes[14..16])?;
    let second = digits(&bytes[17..19])?;
    let rest = &bytes[19..];
    let rest = if rest.first() == Some(&b'.') {
        let end = rest
            .iter()
            .position(|byte| *byte != b'.' && !byte.is_ascii_digit())?;
        if end < 2 || rest[1..end].iter().any(|byte| !byte.is_ascii_digit()) {
            return None;
        }
        &rest[end..]
    } else {
        rest
    };
    if rest != b"Z"
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || day > days_in_month(year, month)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let days = days_from_civil(i64::from(year), month, day);
    if days < 0 {
        return None;
    }
    let seconds = days
        .checked_mul(86_400)?
        .checked_add(i64::from(hour) * 3_600)?
        .checked_add(i64::from(minute) * 60)?
        .checked_add(i64::from(second))?;
    u64::try_from(seconds).ok()
}

fn optional_timestamp(value: Option<&str>) -> StoreResult<Option<u64>> {
    value.map_or(Ok(None), |text| {
        parse_iso8601_utc(text).map(Some).ok_or(StoreError::Invalid)
    })
}

fn digits(bytes: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(u32::from(*byte - b'0'))?;
    }
    Some(value)
}

const fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 0,
    }
}

const fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let year_of_era = year - era * 400;
    let month_prime = (month + 9) % 12;
    let day_of_year = (153 * month_prime as i64 + 2) / 5 + day as i64 - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}
