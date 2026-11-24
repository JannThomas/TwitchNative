Test data, all synthetic: no real stream's video, addresses or tokens.

- `live-init.mp4`, `live-seg1.m4s`, `live-seg2.m4s`: fragmented MP4 (CMAF), and
  `live-ts1.ts`, `live-ts2.ts`: MPEG transport stream — two consecutive
  2-second segments each, H.264 Main 1280x720 at 60 fps (a keyframe every 2 s)
  and AAC-LC 48 kHz stereo, as Twitch serves them. Made with:

  ```sh
  ffmpeg -f lavfi -i testsrc2=size=1280x720:rate=60 -f lavfi -i sine=frequency=440:sample_rate=48000 -t 6 \
    -c:v libx264 -profile:v main -b:v 600k -g 120 -keyint_min 120 -sc_threshold 0 -pix_fmt yuv420p \
    -c:a aac -b:a 64k -ac 2 -f hls -hls_time 2 -hls_segment_type fmp4 -hls_fmp4_init_filename init.mp4 f.m3u8
  # and the same with the default (TS) segment type; segments 1 and 2 are kept.
  ```

- `live-master.m3u8`, `live-media.m3u8`: playlists written by hand in the shape
  Twitch's are (its own tags included), with example.com addresses.
