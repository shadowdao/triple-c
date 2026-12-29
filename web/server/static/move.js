"use strict";

// The line with a code that belongs into the desktop app is an address, and leads here if
// somebody opens it in a browser. The page does not read the code, and first of all takes it
// out of the browser's address and history.
history.replaceState(null, "", location.pathname);
