use crate::{BrowserTarget, EcmaFeature, FeatureSet, generated};
pub(crate) fn required_features(targets: &[BrowserTarget]) -> FeatureSet {
    let mut required = FeatureSet::default();
    for target in targets {
        let engine = target.engine_version(true);
        for feature in EcmaFeature::ALL {
            if !engine.is_some_and(|(index, version)| {
                version >= generated::SYNTAX[feature as usize][index]
            }) {
                required.insert(feature);
            }
        }
    }
    required
}
