//! Keep a fallback for every scanout target. Smithay decides plane eligibility
//! for the actual elements and copies between distinct render and display nodes.
use smithay::backend::allocator::format::FormatSet;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Route {
    Local,
    CopyFromPrimary,
}

#[derive(Default, Debug)]
pub struct RoutePolicy {
    local_failed: bool,
}

impl RoutePolicy {
    pub fn choose(&self, same_gpu: bool, requires_primary: bool, compatible: bool) -> Route {
        if same_gpu || (!requires_primary && compatible && !self.local_failed) {
            Route::Local
        } else {
            Route::CopyFromPrimary
        }
    }

    pub fn failed(&mut self, route: Route) {
        if route == Route::Local {
            self.local_failed = true;
        }
    }
}

/// A secondary must be able to sample everything clients were offered
/// on the default GPU, including the modifier of each format.
pub fn compatible(primary: &FormatSet, local: &FormatSet) -> bool {
    primary.iter().next().is_some() && primary.iter().all(|format| local.contains(format))
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::backend::allocator::{Format, Fourcc, Modifier};

    #[test]
    fn failed_local_composition_stays_on_primary_until_the_target_is_rebuilt() {
        let mut policy = RoutePolicy::default();
        assert_eq!(policy.choose(false, false, true), Route::Local);
        assert_eq!(policy.choose(false, true, true), Route::CopyFromPrimary);
        policy.failed(Route::Local);
        assert_eq!(policy.choose(false, false, true), Route::CopyFromPrimary);
        assert_eq!(policy.choose(true, true, false), Route::Local);
    }

    #[test]
    fn a_matching_fourcc_alone_is_insufficient() {
        let formats = |modifier| {
            [Format {
                code: Fourcc::Argb8888,
                modifier,
            }]
            .into_iter()
            .collect::<FormatSet>()
        };
        assert!(compatible(
            &formats(Modifier::Linear),
            &formats(Modifier::Linear)
        ));
        assert!(!compatible(
            &formats(Modifier::Linear),
            &formats(Modifier::Invalid)
        ));
        assert!(!compatible(&FormatSet::default(), &FormatSet::default()));
    }
}
