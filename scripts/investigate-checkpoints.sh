#!/bin/bash
# Script to investigate checkpoint structure
# This helps understand the actual checkpoint implementation

LIBRARY_PATH="${1:-$HOME/Music/音乐库}"
CHUNKS_DIR="${LIBRARY_PATH}/echo/state/checkpoint-chunks"
STATE_DIR="${LIBRARY_PATH}/echo/state"

echo "=== Echo Checkpoint Investigation ==="
echo "Library: $LIBRARY_PATH"
echo ""

# 1. Check checkpoint metadata files
echo "=== Checkpoint Metadata Files ==="
ls -lh "${STATE_DIR}"/*.json 2>/dev/null | grep checkpoint || echo "No checkpoint metadata files found"
echo ""

# 2. Sample chunk files
echo "=== Sample Chunk Files ==="
echo "Total chunks: $(find "$CHUNKS_DIR" -type f | wc -l | tr -d ' ')"
echo "Total size: $(du -sh "$CHUNKS_DIR" | awk '{print $1}')"
echo ""

# 3. File age distribution
echo "=== File Age Distribution ==="
echo "Created in last 24 hours: $(find "$CHUNKS_DIR" -type f -mtime -1 | wc -l | tr -d ' ')"
echo "Created 1-7 days ago: $(find "$CHUNKS_DIR" -type f -mtime +1 -mtime -7 | wc -l | tr -d ' ')"
echo "Created 7-30 days ago: $(find "$CHUNKS_DIR" -type f -mtime +7 -mtime -30 | wc -l | tr -d ' ')"
echo "Created 30+ days ago: $(find "$CHUNKS_DIR" -type f -mtime +30 | wc -l | tr -d ' ')"
echo ""

# 4. Sample file content
echo "=== Sample File Content ==="
SAMPLE_FILE=$(find "$CHUNKS_DIR" -type f | head -1)
if [ -n "$SAMPLE_FILE" ]; then
    echo "File: $(basename "$SAMPLE_FILE")"
    echo "Size: $(du -h "$SAMPLE_FILE" | awk '{print $1}')"
    echo "Content (first 500 chars):"
    head -c 500 "$SAMPLE_FILE" | jq -C '.' 2>/dev/null || head -c 500 "$SAMPLE_FILE"
    echo ""
    echo "Keys:"
    jq -r 'keys[]' "$SAMPLE_FILE" 2>/dev/null | head -5
fi
echo ""

# 5. Check materialized checkpoint
echo "=== Materialized Checkpoint ==="
if [ -f "${STATE_DIR}/materialized-checkpoint.json" ]; then
    echo "File exists: $(du -h "${STATE_DIR}/materialized-checkpoint.json" | awk '{print $1}')"
    echo "Content structure:"
    jq -r 'keys' "${STATE_DIR}/materialized-checkpoint.json" 2>/dev/null | head -10
else
    echo "No materialized-checkpoint.json found"
fi
echo ""

# 6. Check coverage checkpoint
echo "=== Coverage Checkpoint ==="
if [ -f "${STATE_DIR}/coverage-checkpoint.json" ]; then
    echo "File exists: $(du -h "${STATE_DIR}/coverage-checkpoint.json" | awk '{print $1}')"
    echo "Content structure:"
    jq -r 'keys' "${STATE_DIR}/coverage-checkpoint.json" 2>/dev/null | head -10
else
    echo "No coverage-checkpoint.json found"
fi
echo ""

# 7. Time-based grouping analysis
echo "=== Time-based Grouping Analysis ==="
echo "Files by creation hour (last 10):"
find "$CHUNKS_DIR" -type f -exec stat -f "%Sm %N" -t "%Y-%m-%d %H:00" {} \; 2>/dev/null | \
    awk '{print $1, $2}' | sort | uniq -c | tail -10 || \
find "$CHUNKS_DIR" -type f -exec stat -c "%y %n" {} \; 2>/dev/null | \
    awk '{print $1, $2}' | cut -d':' -f1 | sort | uniq -c | tail -10
echo ""

# 8. Check if files are referenced in metadata
echo "=== Checking File References ==="
if [ -f "${STATE_DIR}/materialized-checkpoint.json" ]; then
    TOTAL_CHUNKS=$(find "$CHUNKS_DIR" -type f | wc -l | tr -d ' ')
    # Try to count references in metadata (this is a guess)
    REFERENCED=$(jq -r 'keys[]' "${STATE_DIR}/materialized-checkpoint.json" 2>/dev/null | wc -l | tr -d ' ')
    echo "Total chunk files: $TOTAL_CHUNKS"
    echo "Entries in materialized checkpoint: $REFERENCED"
    if [ "$TOTAL_CHUNKS" -gt "$REFERENCED" ]; then
        echo "⚠️  Chunk files ($TOTAL_CHUNKS) > metadata entries ($REFERENCED)"
        echo "    This suggests some chunks may be old/unused"
    fi
else
    echo "Cannot check references without metadata file"
fi
echo ""

# 9. Recommendation
echo "=== Recommendations ==="
OLD_FILES=$(find "$CHUNKS_DIR" -type f -mtime +90 | wc -l | tr -d ' ')
if [ "$OLD_FILES" -gt 0 ]; then
    echo "⚠️  Found $OLD_FILES files older than 90 days"
    echo "    Consider investigating if these are still needed"
fi

VERY_OLD=$(find "$CHUNKS_DIR" -type f -mtime +180 | wc -l | tr -d ' ')
if [ "$VERY_OLD" -gt 0 ]; then
    echo "⚠️  Found $VERY_OLD files older than 180 days"
    echo "    These are very likely safe to delete"
fi

echo ""
echo "=== Next Steps ==="
echo "1. Examine the metadata files (materialized-checkpoint.json, coverage-checkpoint.json)"
echo "2. Understand how chunk filenames (hashes) are generated"
echo "3. Determine grouping strategy (time-based, metadata-based, or simple retention)"
echo "4. Implement safe cleanup logic"
