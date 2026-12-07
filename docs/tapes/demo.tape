# README animation: the torrent list, a torrent's detail tabs, adding a magnet and the help.
# Render: sh scripts/render-docs.sh  (VHS in Docker, simulated data, no network)
Output docs/assets/demo.gif
Source docs/tapes/settings.tape

Hide
Type "TERM=xterm-256color /demo/demo" Enter
Sleep 2s
Show
Sleep 2.5s
Down Sleep 800ms
Down Sleep 800ms
Down Sleep 1.2s
Up Sleep 600ms
Up Sleep 600ms
Up Sleep 1s
Type "2" Sleep 2s
Type "3" Sleep 2s
Type "4" Sleep 2s
Type "5" Sleep 2s
Type "1" Sleep 1.2s
Type "a" Sleep 800ms
Type@25ms "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567&dn=sample" Sleep 1.5s
Escape Sleep 800ms
Type "?" Sleep 3s
Escape Sleep 1.5s
