#!/bin/bash
# Temporary script to clean up old operations
# This is not part of automatic maintenance and requires manual execution

set -e

LIBRARY_PATH="${1:-$HOME/Music/音乐库}"
OPERATIONS_DIR="${LIBRARY_PATH}/echo/state/operations"
RETENTION_DAYS="${2:-90}"

echo "=== Echo Operations Cleanup Script ==="
echo "Library: $LIBRARY_PATH"
echo "Operations dir: $OPERATIONS_DIR"
echo "Retention: $RETENTION_DAYS days"
echo ""

if [ ! -d "$OPERATIONS_DIR" ]; then
    echo "Error: Operations directory not found: $OPERATIONS_DIR"
    exit 1
fi

# Check current size
echo "Current operations size:"
du -sh "$OPERATIONS_DIR"
echo ""

# Count files older than retention period
OLD_FILES=$(find "$OPERATIONS_DIR" -type f -mtime +$RETENTION_DAYS | wc -l | tr -d ' ')
echo "Files older than $RETENTION_DAYS days: $OLD_FILES"

if [ "$OLD_FILES" -eq 0 ]; then
    echo "No old files to delete."
    exit 0
fi

# Calculate space that will be freed
echo "Calculating space to be freed..."
SPACE_TO_FREE=$(find "$OPERATIONS_DIR" -type f -mtime +$RETENTION_DAYS -exec du -ch {} + | grep total$ | awk '{print $1}')
echo "Estimated space to free: $SPACE_TO_FREE"
echo ""

# Ask for confirmation
read -p "Delete $OLD_FILES files? (yes/no): " CONFIRM
if [ "$CONFIRM" != "yes" ]; then
    echo "Cancelled."
    exit 0
fi

# Backup before deletion (optional)
read -p "Create backup before deletion? (yes/no): " BACKUP
if [ "$BACKUP" == "yes" ]; then
    BACKUP_DIR="/tmp/echo-operations-backup-$(date +%Y%m%d-%H%M%S)"
    echo "Creating backup to: $BACKUP_DIR"
    mkdir -p "$BACKUP_DIR"
    find "$OPERATIONS_DIR" -type f -mtime +$RETENTION_DAYS -exec cp --parents {} "$BACKUP_DIR" \; 2>/dev/null || \
    find "$OPERATIONS_DIR" -type f -mtime +$RETENTION_DAYS | while read file; do
        rel_path="${file#$OPERATIONS_DIR/}"
        mkdir -p "$BACKUP_DIR/$(dirname "$rel_path")"
        cp "$file" "$BACKUP_DIR/$rel_path"
    done
    echo "Backup created: $BACKUP_DIR"
    echo ""
fi

# Delete old files
echo "Deleting old files..."
DELETED=0
find "$OPERATIONS_DIR" -type f -mtime +$RETENTION_DAYS | while read file; do
    rm "$file" && DELETED=$((DELETED + 1))
done

echo "Deleted $OLD_FILES files"
echo ""

# Show final size
echo "New operations size:"
du -sh "$OPERATIONS_DIR"
echo ""

# Clean empty directories
echo "Cleaning empty directories..."
find "$OPERATIONS_DIR" -type d -empty -delete
echo "Done."
