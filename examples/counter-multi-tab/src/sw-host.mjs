// SharedWorker host script — this file's ONLY job is to install the
// SDK's SharedWorker capsule host. Browsers dedup SharedWorker
// instances by (script URL, origin), so all tabs on this page point
// at ONE worker running ONE runtime-guest.
//
// The @wasmos/sdk/shared-worker-host module owns everything else —
// InPageTransport bootstrap, session lifecycle, patch fan-out.

import { installSharedWorkerHost } from "@wasmos/sdk/shared-worker-host";

installSharedWorkerHost();
