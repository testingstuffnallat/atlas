# Base planner: integrity and power evidence

These are static findings from the selected local Subnautica installation, not observations of a running Unity simulation. The authored importer reads code evidence and serialized prefab fields locally, then writes numeric rules into the user's private `base-planner.json`. Neither decompiled game source nor a shipped table of game data is needed in Atlas.

The relevant authored extraction code is `tools/base_planner_rules.py`; the independent calculations are in `src/base_planner_energy.rs`. Numeric values below describe the inspected game build. A new import extracts them again instead of assuming they remain unchanged.

## Structural integrity

`BaseHullStrength.OnPostRebuildGeometry` starts each actual Base component at **10 integrity**. It includes a cell only if `Base.GridToWorld(cell).y < 0`; an above-water cell contributes neither damage nor reinforcement. Therefore the planning depth datum and each piece's vertical position both matter.

`Base.ApplyDepthScaling` applies this multiplier **only to negative contributions**:

```
max(1, 1 + (depth_metres - 100) / 1000)
```

Positive foundation/reinforcement benefits do not become larger at depth. Depths up to 100 m have the ordinary negative cost; at 1100 m the negative contributions double. In the game the ocean level is subtracted from each cell's world height. The planner uses its depth slider as the ocean-relative datum, subtracts the placed cell's height, and applies the test independently per piece.

`Base.GetHullStrength` adds the normalized cell contribution and its occupied faces. The cell's `isGlass` flag doubles the negative **cell** contribution; it does not double separately fitted hatch/window costs. Faces marked `OccupiedByOtherFace` are aliases and are not counted again. Footprint cells marked `OccupiedByOtherCell` likewise have zero additional hull cost.

The inspected root cell contributions are:

| Cell | Integrity |
|---|---:|
| Multipurpose room (`Room`) | −1.25 |
| Foundation or wall foundation | +2 |
| Corridor | −1 |
| Observatory | −3 |
| Vertical connector | −0.5 |
| Moonpool, either rotation | −5 |
| Scanner room, either rotation | −1 |
| Control room, either rotation | −1 |
| Large room, either rotation | −4 |

The inspected face contributions are window −1, hatch −1, reinforcement +7, closed/open bulkhead +3, water-filtration machine −1, partition +0.2, room glass dome −2 and large-room glass dome −4. Other ordinary faces/modules in the table have zero contribution. These are per occupied gameplay cell/face, not per triangle, renderer or visual wall panel.

The planner separates hull reserves by connected planned base network. A positive aggregate across disconnected bases must not hide a negative network: the UI should show each network's result. This is only as accurate as the imported socket/network topology. Free-standing devices do not gain an independent reserve of 10 integrity.

With reinforcements required, a negative total allows pressure damage: `BaseHullStrength.CrushDamageUpdate` damages one eligible cell for 10 every two seconds. This is a risk indicator, not a damage simulation in the planner. Creative/game modes that disable reinforcement requirements do not apply the same pressure behavior.

## Power units and assumptions

All rates are energy units per normal **game second**, not watts and not per rendered frame. Storage capacity is a separate quantity. Generation assumes the device is constructed and has room in storage. Reactor generation assumes usable fuel; adding rods/items affects endurance, not the device's maximum generation rate. The planner does not simulate relay reach or battery completion. Exterior generators are grouped with the base their membership names, or otherwise the nearest structural base, so the per-base day/night simulation includes their output with that base's load; this grouping is not a relay-reach proof. Operating assumptions (chosen depth/sunlight, thermal temperature, fuelled reactors (or the chosen loaded fuel, which depletes in the simulation and shows endurance at full output), running filtration, active scanner rate, full standard charger set, vehicle battery capacity) are labelled in the Energy section. New thermal plants start at 25 °C, which is no output until a temperature is chosen.

### Solar panels

`SolarPanel.Update` changes power by `1.25 × depth_factor × local_light × biome_sunlight` per game second. `GetDepthScalar` evaluates the serialized Unity AnimationCurve at:

```
clamp01((maxDepth - depth) / maxDepth)
```

The inspected prefab overrides `maxDepth` to **250 m**; the class initializer's 200 m is not the shipped prefab setting. Its PowerSource storage is **75**. The depth curve is nonlinear, and its actual Hermite keyframes/tangents must be imported. Do not substitute a linear depth fade. The curve can have small undershoots near its first key; the game does not clamp its evaluated output.

`GetSunScalar` multiplies `DayNightCycle.GetLocalLightScalar()` by the biome sunlight scale. The local-light method derives a clamped scalar from light intensity and RGB color. A standalone planner cannot know actual cloud/daylight/biome state. Its daylight slider represents the effective local-light/biome factor, with 1 being the optimistic fully lit case. Night or an opaque cave can have zero solar output even at shallow depth.

### Thermal plants

`ThermalPlant.AddPower` runs every two seconds, with maximum average output **1.6500001 units/s** at normal game speed. The temperature multiplier is `clamp01((temperature - 25) / 75)`: no output at or below 25 °C and maximum output at/above 100 °C. The inspected storage capacity is **250**. Each plant therefore needs its own temperature setting.

`QueryTemperature` keeps the maximum of its saved temperature and the latest queried temperature. A planning temperature slider is an explicit chosen operating condition, not a prediction of water temperature or the game object's remembered temperature.

### Reactors

`BaseBioReactor.Update` limits output to **5/6 units/s** (50/minute). `BaseNuclearReactor.Update` limits output to **4.1666665 units/s** (approximately 250/minute). Both stop filling once their PowerSource is full and require usable fuel.

Their builder ghost prefabs do **not** contain the actual built module's PowerSource. The separate `Submarine/Build/BaseBioReactorModule.prefab` supplies **500 storage**, and `Submarine/Build/BaseNuclearReactorModule.prefab` supplies **2500 storage** in the inspected installation. These paths are present in the game's prefab database and Addressables catalog. The importer reads their actual PowerSource fields separately from the visible `Base/GeneratorPieces` room reactor geometry; the generic PowerSource class default is not used. If a different installation cannot resolve these modules, capacity stays unknown rather than guessed.

### Water filtration

`FiltrationMachine.UpdateFiltering` consumes **0.85 units/s** while either the water or salt cycle is progressing. It does not consume twice that rate when both are progressing. The planner treats fitted filters as running, as requested; actual full output slots or stopped cycles can lower the real load.

### Chargers

`Charger.Update` requests `chargeSpeed × battery_capacity` per game second for each partially discharged battery. It sums all active requests, draws that amount from the relay when enough power exists, and distributes consumed energy among the active batteries. A charger without a battery, with full batteries or with insufficient supply does not sustain the estimated full load.

The inspected serialized values differ from the base class defaults:

| Charger | Slots | Fraction of capacity/s | Standard cell capacity | All standard slots charging |
|---|---:|---:|---:|---:|
| Battery charger | 4 | 0.0015 | 100 | 0.6 units/s |
| Power-cell charger | 2 | 0.0025 | 200 | 1 units/s |

The corresponding ion battery/cell capacities in the inspected prefabs are 500/1000, so their demand is higher at the same fractional charge rate. The initial planner's Charging toggle assumes a full set of partially discharged **standard** batteries/cells and labels that assumption. Disabled Charging excludes the device's charging demand.

### Moonpools

Vehicle charging is implemented in `Vehicle.UpdateEnergyRecharge`, not `VehicleDockingBay`. It starts after a four-second docking delay and requests up to **0.0025 × total vehicle battery capacity** each one-second update, bounded by missing charge. It draws the consumed amount from the enclosing base relay. There is no fixed universal Moonpool charging rate.

A Moonpool Charging toggle assumes a standard Seamoth power cell (capacity 200, therefore 0.5 units/s). A Prawn, ion cells or other battery configuration changes that load; this must remain a visible assumption until vehicle/cell configuration is exposed. An unoccupied Moonpool or a fully charged vehicle is not a continuous charger load.

### Other equipment

`MapRoomFunctionality.Update` requests **0.15 units/s** idle, or **0.5 units/s** while scanning. The Scanning toggle switches between those modes. Both `BaseSpotLight.UpdatePower` and `TechLight.UpdatePower` draw **0.2 units/s** while constructed and powered, in three-second charging steps. TechLight finds a valid base relay within 20 m; the aggregate planning estimate does not validate relay reach.

`Fabricator` and `Workbench` inherit `GhostCrafter`, which charges **5 energy per craft**. These action costs are annotated rather than incorrectly treated as a permanent per-second load. `VendingMachine` and `CoffeeVendingMachine` check whether their relay is powered but contain no energy-consumption call; they are not continuous consumers. `MedicalCabinet` and `Radio` have no continuous power drain in the inspected classes. A powered-state requirement must not be turned into an invented energy rate.

## Boundaries and reproducibility

The formulas above come from the listed methods and serialized prefabs. Decompiled evidence remains outside the repository in the private import/build work directory. The rule extractor records SHA-256 hashes of that evidence in its private output. Placement validity, exact grid topology and attachment occupancy are documented separately in `BASE_PLACEMENT_RULES.md`.

The planner is not the Unity physics engine. A passing static calculation is not proof that every layout, base merge, collider or modded game component will behave identically at runtime. Unknown source values remain unknown. Terrain collision is deliberately omitted from placement by the requested planner design.
