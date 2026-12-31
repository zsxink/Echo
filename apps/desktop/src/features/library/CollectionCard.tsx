import { useState } from "react";

import { assetUrl } from "../../bridge";
import { Icon } from "../../app/Icon";
import type { CatalogCollectionView } from "../../ipc/ipc-types.generated";
import { coverClass } from "./coverClass";

export function CollectionCard({
  entry,
  kind,
  onOpen,
}: {
  readonly entry: CatalogCollectionView;
  readonly kind: "artist" | "album";
  readonly onOpen: (entry: CatalogCollectionView) => void;
}) {
  const [artworkUnavailable, setArtworkUnavailable] = useState(false);
  const artwork = entry.coverKey && !artworkUnavailable ? assetUrl(entry.coverKey, "list") : null;
  const title = kind === "artist" ? "歌手" : "专辑";
  const subtitle =
    kind === "artist" ? `${entry.songCount} 首歌曲` : `${entry.artist} · ${entry.songCount} 首歌曲`;
  const identity = `${entry.artistKey}:${entry.albumKey ?? ""}`;

  return (
    <button
      type="button"
      className="collection-card"
      aria-label={`打开${title} ${entry.name}`}
      onClick={() => onOpen(entry)}
    >
      <span className={`collection-art collection-art-wrap cover ${coverClass(identity)}`}>
        {artwork ? (
          <img
            loading="lazy"
            decoding="async"
            src={artwork}
            alt=""
            onError={() => setArtworkUnavailable(true)}
          />
        ) : (
          <span className="collection-art-fallback" aria-hidden="true">
            <Icon name={kind === "artist" ? "artist" : "album"} />
          </span>
        )}
      </span>
      <span className="collection-copy">
        <strong>{entry.name}</strong>
        <span>{subtitle}</span>
      </span>
    </button>
  );
}
