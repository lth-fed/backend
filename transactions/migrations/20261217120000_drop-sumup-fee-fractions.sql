-- SumUp's fee depends on the card that was used (premium cards cost more), so our fraction
-- heuristic was wrong. The real fee now comes from `fee_amount` on the SumUp transaction.
alter table client_ids
    drop column sumup_online_fee_fraction,
    drop column sumup_physical_fee_fraction;
