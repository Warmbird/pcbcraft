//! An ordered walk through named constructions. The construction is always resolved
//! top to bottom; only traversal reverses when starting on the back of the board.
use super::*;
use crate::board::{
    fabrication_profile::ConstructionPolicy,
    setup::via_types::{ResolvedViaConstruction, Review, review_construction},
};

pub(in super::super) struct Chain {
    pub(super) steps: Vec<ResolvedViaConstruction>,
    /// One track per entry: pad stub, intermediate links and final exit.
    pub(super) route_layers: Vec<Uuid>,
    pub(super) review: Review,
    staggered: bool,
}

impl Chain {
    pub(super) fn resolve(view: BoardView<'_>, params: &Value) -> Result<Option<Self>, CommandError> {
        let invalid = CommandError::InvalidParams;
        let staggered = match params["pattern"].as_str() {
            None | Some("through") => {
                if params.get("via_type_ids").is_some() || params.get("profile").is_some() || params["enforce"] == true {
                    return Err(invalid("via_type_ids and profile review need a stepped or staggered pattern".into()));
                }
                return Ok(None);
            }
            Some("stepped") => false,
            Some("staggered") => true,
            _ => return Err(invalid("unknown escape pattern".into())),
        };
        if params.get("via_diameter_nm").is_some() || params.get("via_drill_nm").is_some() {
            return Err(invalid("use the named constructions' via sizes, not diameter or drill overrides".into()));
        }
        let ids: Vec<Uuid> = param(params, "via_type_ids")?;
        let setup = view.setup().ok_or_else(|| invalid("named escapes require Board Setup with via types".into()))?;
        let (profile, enforce) = parse_via_profile_options(params)?;
        let stack = copper_stack(view.project());
        let mut steps = Vec::new();
        let mut route_layers = Vec::new();
        let mut review = Review::default();
        for id in ids {
            let via_type = setup
                .stackup()
                .via_types
                .iter()
                .find(|t| t.id == id)
                .ok_or_else(|| invalid(format!("no via type mapping for {id} on this board")))?;
            let step = via_type.resolve(&stack).map_err(invalid)?;
            let span = step.span.as_ref().ok_or_else(|| invalid(format!("{} is through; select a blind or buried span", via_type.name)))?;
            if steps.is_empty() {
                if Some(&span.start()) == stack.first() {
                    route_layers.push(span.start());
                } else if Some(&span.end()) == stack.last() {
                    route_layers.push(span.end());
                } else {
                    return Err(invalid(format!("{} must start at a board surface", via_type.name)));
                }
            }
            let (from, to) = if route_layers.first() == stack.first() { (span.start(), span.end()) } else { (span.end(), span.start()) };
            if let Some(&previous) = route_layers.last()
                && previous != from
            {
                return Err(invalid(format!("{} does not continue inward from copper layer {previous}", via_type.name)));
            }
            if setup.copper(to).and_then(|c| c.role) == Some(CopperRole::Plane) {
                return Err(invalid(format!("{} needs a signal track on plane layer {to}", via_type.name)));
            }
            if let Some(p) = &profile {
                let result = review_construction(&via_type.name, &step, setup, p).map_err(invalid)?;
                review.errors.extend(result.errors);
                review.conflicts.extend(result.conflicts);
                review.unverified.extend(result.unverified);
            }
            route_layers.push(to);
            steps.push(step);
        }
        // Both layouts use separated holes, never coaxial stacked vias.
        if let Some(p) = profile {
            let label = format!("{} revision {}: staggered blind/buried vias", p.name, p.revision);
            match p.constraints.via_capabilities.and_then(|c| c.blind_buried).and_then(|b| b.staggered) {
                Some(ConstructionPolicy::Allowed) => {}
                Some(ConstructionPolicy::Prohibited) => review.conflicts.push(format!("{label} prohibited")),
                Some(ConstructionPolicy::Restricted) => review.unverified.push(format!("{label} restricted; confirm process conditions")),
                None => review.unverified.push(format!("{label} policy unspecified")),
            }
        }
        if enforce && !review.conflicts.is_empty() {
            return Err(invalid(review.conflicts.join("; ")));
        }
        if !review.errors.is_empty() {
            return Err(invalid(review.errors.join("; ")));
        }
        Ok(Some(Self { steps, route_layers, review, staggered }))
    }

    /// Alternately turn 45 degrees to either side of the escape axis. A stepped
    /// chain instead keeps advancing along the same ray. Both have positive travel.
    fn link_direction(&self, [x, y]: [i64; 2], index: usize, side: i64) -> [i64; 2] {
        if !self.staggered {
            return [x, y];
        }
        let turn = if index % 2 == 1 { side } else { -side };
        [(x - turn * y).signum(), (y + turn * x).signum()]
    }
}

impl Planner<'_> {
    /// No tentative link enters the overlay or byte budget until the complete
    /// chain, exit and continuation fit. Monotone spans share copper only with
    /// their neighbours, whose land and hole separation sets the link length.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn escape_chain(
        &mut self,
        view: BoardView<'_>,
        chain: &Chain,
        index: usize,
        (footprint, number): (&str, &str),
        directions: &[[i64; 2]],
        reach_nm: i64,
        width_nm: i64,
        gap: i64,
        edge: i64,
        counts: (usize, usize),
        size: &mut crate::persistence::RouteBudget,
    ) -> Result<Result<Escaped, Value>, CommandError> {
        let pad = &self.query.objects()[index];
        let center = pad.at;
        let name = pad.name.clone();
        let net = pad.net.clone();
        let net_id = self.pad_net(index);
        let hole_gap = view.effective_rules().hole_spacing.hole_to_hole_nm.unwrap_or(0);
        let mut first_block = None;
        let mut capacity = None;
        let (Some(&exit_layer), Some(last)) = (chain.route_layers.last(), chain.steps.last()) else {
            return Err(CommandError::InvalidParams("missing via chain".into()));
        };
        let exit_len = last.diameter_nm as f64 / 2. + gap as f64 + width_nm as f64 / 2.;
        for &direction in directions {
            let extent = pad_extent(&pad.contour, center, unit(direction));
            let start = extent + gap as f64 + chain.steps[0].diameter_nm as f64 / 2.;
            for extra in (0..=reach_nm).step_by(STEP_NM as usize) {
                let first = offset(center, unit(direction), start + extra as f64);
                if !within_reach(center, first, start + reach_nm as f64) {
                    continue;
                }
                'candidate: for &side in if chain.staggered { &[1, -1][..] } else { &[1][..] } {
                    let mut tracks = Vec::new();
                    let mut vias = Vec::new();
                    let mut from = center;
                    for (i, step) in chain.steps.iter().enumerate() {
                        yield_unit().await;
                        let at = if i == 0 {
                            first
                        } else {
                            let prev = &chain.steps[i - 1];
                            let land = (prev.diameter_nm + step.diameter_nm) as f64 / 2. + gap as f64;
                            let holes = (prev.drill_nm + step.drill_nm) as f64 / 2. + hole_gap as f64;
                            // One grid unit absorbs rounding in both coordinates.
                            offset(from, unit(chain.link_direction(direction, i, side)), land.max(holes) + GRID_NM as f64)
                        };
                        let layer = chain.route_layers[i];
                        let Some(stub) = segment(from, at, width_nm, &mut first_block) else { continue 'candidate };
                        let land = Contour::capsule(at, at, step.diameter_nm as f64 / 2.);
                        if let Some(block) = self.check(view, None, index, layer, at, Some((&land, &step.layers)), &stub, edge, i == 0)? {
                            first_block.get_or_insert(block);
                            continue 'candidate;
                        }
                        let drill = Contour::capsule(at, at, step.drill_nm as f64 / 2.);
                        if let Some(drills) = &self.drills
                            && let Some(block) = drills.check_drill(self, index, &drill, at, &step.layers)?
                        {
                            first_block.get_or_insert(block);
                            continue 'candidate;
                        }
                        tracks.push(Track { id: crate::fresh_id()?, locked: false, layer, width_nm, start: from, end: at });
                        vias.push(Via {
                            span: step.span.clone(),
                            via_type_id: step.via_type_id,
                            ..through_via(at, step.diameter_nm, step.drill_nm)?
                        });
                        from = at;
                    }
                    let endpoint = offset(from, unit(direction), exit_len);
                    let Some(exit) = segment(from, endpoint, width_nm, &mut first_block) else { continue };
                    if let Some(block) = self.check(view, None, index, exit_layer, endpoint, None, &exit, edge, false)? {
                        first_block.get_or_insert(block);
                        continue;
                    }
                    let Some(channel) = self.free_channel(view, index, exit_layer, endpoint, direction, width_nm, edge, &mut first_block).await?
                    else {
                        continue;
                    };
                    tracks.push(Track { id: crate::fresh_id()?, locked: false, layer: exit_layer, width_nm, start: from, end: endpoint });
                    if let Err(message) = size.reserve_route(counts, &tracks, &vias) {
                        capacity = Some(message);
                        continue;
                    }
                    self.add_escape_obstacle(index, "reserved continuation", channel, vec![exit_layer])?;
                    for (via, step) in vias.iter().zip(&chain.steps) {
                        if let Some(drills) = &mut self.drills {
                            drills.stage(index, Contour::capsule(via.at, via.at, via.drill_nm as f64 / 2.), &name, Some(step.layers.clone()));
                        }
                        self.add_escape_obstacle(
                            index,
                            "planned via",
                            Contour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.),
                            step.layers.clone(),
                        )?;
                    }
                    for track in &tracks {
                        self.add_escape_obstacle(index, "planned track", Contour::segment(track.start, track.end, width_nm)?, vec![track.layer])?;
                    }
                    return Ok(Ok(Escaped {
                        pad: (footprint.to_owned(), number.to_owned()),
                        net,
                        net_id,
                        direction,
                        exit_layer,
                        endpoint,
                        vias,
                        tracks,
                    }));
                }
            }
        }
        if let Some(message) = capacity {
            return Ok(Err(json!({"reason":"capacity","message":message})));
        }
        let mut refusal = json!({"reason":"no_free_spot","message":format!("no clear named via chain and exit within reach of {name}")});
        if let Some(block) = first_block {
            refusal["blocked"] = block.report();
        }
        Ok(Err(refusal))
    }
}
