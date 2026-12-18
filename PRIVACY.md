# Privacy

png2svg collects no data. It has no accounts, no analytics and no ads.

Pictures are converted on your computer and never leave it. The program keeps
its own files (settings, recent files, the automatic backup of the open work)
in `%LOCALAPPDATA%\png2svg`.

The only network request: the version from GitHub asks
`api.github.com` whether a newer release exists, and downloads it when you
click *Install*. That request carries no information about you or your
pictures. Set `PNG2SVG_NO_UPDATE=1` to turn it off. The Microsoft Store version
makes no network requests at all; the Store updates it.
